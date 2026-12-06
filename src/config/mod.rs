//! Runtime configuration loader and node endpoint definitions for `sparktop`.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Default automatic vLLM role inference mode.
pub const VLLM_ROLE_AUTO: &str = "auto";
/// Explicit vLLM cluster head / metrics server role.
pub const VLLM_ROLE_SERVER: &str = "server";
/// Explicit distributed vLLM worker role (does not expose `/metrics` directly).
pub const VLLM_ROLE_WORKER: &str = "worker";

/// Errors produced when loading or parsing `sparktop` configuration.
#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("{0}")]
    Io(#[from] std::io::Error),
    #[error("parse {path}: {source}")]
    Parse {
        path: String,
        #[source]
        source: serde_yaml::Error,
    },
    #[error("{0}")]
    Validation(String),
}

/// One DGX Spark host running `node_exporter` (`:9100`) and `dcgm-exporter` (`:9400`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Node {
    /// Display name; falls back to `host` when empty.
    #[serde(default)]
    pub name: String,
    /// Hostname or IP address (required).
    #[serde(default)]
    pub host: String,
    /// `node_exporter` port (default `9100`).
    #[serde(default)]
    pub node_port: u16,
    /// `dcgm-exporter` port (default `9400`).
    #[serde(default)]
    pub gpu_port: u16,
    /// vLLM `/metrics` port (e.g. `8000`); `0` disables workload scraping.
    #[serde(default)]
    pub vllm_port: u16,
    /// `auto` (default), `server`, or `worker`.
    #[serde(default)]
    pub vllm_role: String,
}

const fn port_or(port: u16, default_port: u16) -> u16 {
    if port == 0 { default_port } else { port }
}

impl Node {
    /// Returns the display name for this node (`name` if non-empty, else `host`).
    pub fn display(&self) -> &str {
        if self.name.trim().is_empty() {
            &self.host
        } else {
            &self.name
        }
    }

    /// Returns the `node_exporter` `/metrics` URL.
    pub fn node_url(&self) -> String {
        format!(
            "http://{}:{}/metrics",
            self.host,
            port_or(self.node_port, 9100)
        )
    }

    /// Returns the `dcgm-exporter` `/metrics` URL.
    pub fn gpu_url(&self) -> String {
        format!(
            "http://{}:{}/metrics",
            self.host,
            port_or(self.gpu_port, 9400)
        )
    }

    /// Returns the `vLLM` `/metrics` URL, or `""` if `vllm_port` is 0 or the role is `worker`.
    pub fn vllm_url(&self) -> String {
        if self.vllm_port == 0 || self.normalized_vllm_role() == VLLM_ROLE_WORKER {
            return String::new();
        }
        format!("http://{}:{}/metrics", self.host, self.vllm_port)
    }

    /// Returns the normalized inference role (`"auto"`, `"server"`, or `"worker"`).
    pub fn normalized_vllm_role(&self) -> String {
        let role = self.vllm_role.trim().to_ascii_lowercase();
        if role.is_empty() {
            VLLM_ROLE_AUTO.to_string()
        } else {
            role
        }
    }
}

fn default_interval() -> String {
    "2s".to_string()
}

const fn default_history() -> usize {
    60
}

/// Parsed `sparktop` configuration file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Config {
    /// Poll interval, e.g. `"2s"`.
    #[serde(default = "default_interval")]
    pub interval: String,
    /// Per-scrape budget, e.g. `"8s"` (defaults to `4 * interval`, clamped to `5s..=30s`).
    #[serde(default)]
    pub timeout: String,
    /// Points kept per sparkline.
    #[serde(default = "default_history")]
    pub history: usize,
    /// Optional built-in theme name.
    #[serde(default)]
    pub theme: String,
    /// Monitored DGX Spark nodes.
    #[serde(default)]
    pub nodes: Vec<Node>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            interval: default_interval(),
            timeout: String::new(),
            history: default_history(),
            theme: String::new(),
            nodes: Vec::new(),
        }
    }
}

impl Config {
    /// Returns a `Config` with sane defaults and no nodes.
    pub fn new_default() -> Self {
        Self::default()
    }

    /// Returns the validated poll interval (`>= 250ms`, falling back to `2s`).
    pub fn poll_every(&self) -> Duration {
        match parse_duration(self.interval.trim()) {
            Ok(d) if d >= Duration::from_millis(250) => d,
            _ => Duration::from_secs(2),
        }
    }

    /// Returns the per-scrape timeout budget.
    /// If `timeout` is unset, defaults to `max(5s, 4 * poll_every())`, clamped to `30s`.
    pub fn scrape_timeout(&self) -> Duration {
        let trimmed = self.timeout.trim();
        if !trimmed.is_empty()
            && let Ok(d) = parse_duration(trimmed)
            && !d.is_zero()
        {
            return d;
        }
        let every = self.poll_every();
        let d = every.saturating_mul(4);
        d.clamp(Duration::from_secs(5), Duration::from_secs(30))
    }

    /// Returns the validated sparkline history length (`60` if `history <= 1`).
    pub const fn history_len(&self) -> usize {
        if self.history <= 1 { 60 } else { self.history }
    }
}

/// Parses a Go-style duration string (e.g. `"2s"`, `"500ms"`, `"1.5s"`, `"1m30s"`).
pub fn parse_duration(input: &str) -> Result<Duration, String> {
    let s = input.trim();
    if s.is_empty() {
        return Err("empty duration".to_string());
    }
    if s == "0" {
        return Ok(Duration::ZERO);
    }
    if s.starts_with('-') {
        return Err(format!("negative duration not supported: {s}"));
    }
    let s = s.strip_prefix('+').unwrap_or(s);

    let mut rest = s;
    let mut total_nanos: f64 = 0.0;
    let mut parsed_any = false;

    while !rest.is_empty() {
        let num_end = rest
            .find(|c: char| !c.is_ascii_digit() && c != '.')
            .unwrap_or(rest.len());
        if num_end == 0 {
            return Err(format!("invalid duration {input:?}"));
        }
        let num_str = &rest[..num_end];
        let val: f64 = num_str
            .parse()
            .map_err(|_| format!("invalid number in duration {input:?}"))?;
        rest = &rest[num_end..];

        let unit_end = rest
            .find(|c: char| c.is_ascii_digit() || c == '.')
            .unwrap_or(rest.len());
        if unit_end == 0 {
            return Err(format!("missing unit in duration {input:?}"));
        }
        let unit = &rest[..unit_end];
        rest = &rest[unit_end..];

        let multiplier = match unit {
            "ns" => 1.0,
            "us" | "µs" | "μs" => 1_000.0,
            "ms" => 1_000_000.0,
            "s" => 1_000_000_000.0,
            "m" => 60.0 * 1_000_000_000.0,
            "h" => 3600.0 * 1_000_000_000.0,
            _ => return Err(format!("unknown unit {unit:?} in duration {input:?}")),
        };
        total_nanos += val * multiplier;
        parsed_any = true;
    }

    if !parsed_any || !total_nanos.is_finite() || total_nanos < 0.0 {
        return Err(format!("invalid duration {input:?}"));
    }
    Ok(Duration::from_nanos(total_nanos.round() as u64))
}

/// Formats a `Duration` using compact Go-style notation (e.g. `"1s"`, `"2s"`, `"500ms"`).
pub fn format_duration(d: Duration) -> String {
    let nanos = d.as_nanos();
    if nanos == 0 {
        return "0s".to_string();
    }
    if nanos.is_multiple_of(1_000_000_000) {
        let secs = nanos / 1_000_000_000;
        if secs >= 60 && secs.is_multiple_of(60) {
            let mins = secs / 60;
            return format!("{mins}m0s");
        }
        return format!("{secs}s");
    }
    if nanos.is_multiple_of(1_000_000) {
        return format!("{}ms", nanos / 1_000_000);
    }
    format!("{:.1}s", d.as_secs_f64())
}

fn user_home_dir() -> Option<PathBuf> {
    env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
}

/// Returns the preferred path for a new config file:
/// `$XDG_CONFIG_HOME/sparktop/config.yaml`, falling back to `~/.config/sparktop/config.yaml`.
pub fn default_path() -> String {
    if let Ok(d) = env::var("XDG_CONFIG_HOME")
        && !d.is_empty()
    {
        return PathBuf::from(d)
            .join("sparktop")
            .join("config.yaml")
            .to_string_lossy()
            .into_owned();
    }
    let Some(home) = user_home_dir() else {
        return String::new();
    };
    home.join(".config")
        .join("sparktop")
        .join("config.yaml")
        .to_string_lossy()
        .into_owned()
}

/// Returns candidate config paths in lookup order. The first one that exists on disk wins.
pub fn search_paths() -> Vec<String> {
    let mut out = Vec::new();
    let def = default_path();
    if !def.is_empty() {
        out.push(def);
    }
    if let Ok(d) = env::var("XDG_CONFIG_HOME")
        && !d.is_empty()
    {
        out.push(
            PathBuf::from(d)
                .join("sparkmon")
                .join("config.yaml")
                .to_string_lossy()
                .into_owned(),
        );
    }
    if let Some(home) = user_home_dir() {
        out.push(
            home.join(".sparktop")
                .join("config.yaml")
                .to_string_lossy()
                .into_owned(),
        );
        out.push(
            home.join(".config")
                .join("sparkmon")
                .join("config.yaml")
                .to_string_lossy()
                .into_owned(),
        );
        out.push(
            home.join(".sparkmon")
                .join("config.yaml")
                .to_string_lossy()
                .into_owned(),
        );
    }
    out.push("config.yaml".to_string());
    out
}

/// Picks the first existing path in `search_paths()`, or returns `""` if none exist.
pub fn resolve() -> String {
    for p in search_paths() {
        if Path::new(&p).exists() {
            return p;
        }
    }
    String::new()
}

/// Reads and validates a YAML configuration file from `path`.
pub fn load(path: impl AsRef<Path>) -> Result<Config, ConfigError> {
    let path_ref = path.as_ref();
    let path_str = path_ref.to_string_lossy().into_owned();
    let bytes = fs::read_to_string(path_ref)?;
    let mut cfg: Config = serde_yaml::from_str(&bytes).map_err(|source| ConfigError::Parse {
        path: path_str.clone(),
        source,
    })?;
    if cfg.interval.trim().is_empty() {
        cfg.interval = default_interval();
    }
    for (idx, node) in cfg.nodes.iter().enumerate() {
        if node.host.trim().is_empty() {
            return Err(ConfigError::Validation(format!(
                "{path_str}: node {} is missing 'host'",
                idx + 1
            )));
        }
        match node.normalized_vllm_role().as_str() {
            VLLM_ROLE_AUTO | VLLM_ROLE_SERVER | VLLM_ROLE_WORKER => {}
            _ => {
                return Err(ConfigError::Validation(format!(
                    "{path_str}: node {} has invalid vllm_role {:?} (want auto, server, or worker)",
                    idx + 1,
                    node.vllm_role
                )));
            }
        }
    }
    Ok(cfg)
}

/// Parses a comma-separated `"name=host"` list from the `-nodes` / `--nodes` flag.
/// `"host"` alone (no `"="`) is allowed; the host doubles as the display name.
pub fn parse_nodes_flag(s: &str) -> Result<Vec<Node>, ConfigError> {
    let mut out = Vec::new();
    for raw_part in s.split(',') {
        let part = raw_part.trim();
        if part.is_empty() {
            continue;
        }
        let (name, host) = match part.split_once('=') {
            Some((n, h)) => (n.trim(), h.trim()),
            None => ("", part),
        };
        if host.is_empty() {
            return Err(ConfigError::Validation(format!(
                "bad node spec {part:?} (want name=host)"
            )));
        }
        out.push(Node {
            name: name.to_string(),
            host: host.to_string(),
            ..Node::default()
        });
    }
    if out.is_empty() {
        return Err(ConfigError::Validation(format!(
            "no nodes parsed from {s:?}"
        )));
    }
    Ok(out)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn test_vllm_roles() {
        let worker = Node {
            host: "worker".to_string(),
            vllm_port: 8000,
            vllm_role: " WORKER ".to_string(),
            ..Node::default()
        };
        assert_eq!(worker.normalized_vllm_role(), VLLM_ROLE_WORKER);
        assert_eq!(worker.vllm_url(), "");

        let server = Node {
            host: "server".to_string(),
            vllm_port: 8000,
            vllm_role: VLLM_ROLE_SERVER.to_string(),
            ..Node::default()
        };
        assert_eq!(server.vllm_url(), "http://server:8000/metrics");
    }

    #[test]
    fn test_load_rejects_invalid_vllm_role() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("config.yaml");
        fs::write(&path, "nodes:\n  - host: spark-01\n    vllm_role: leader\n").unwrap();

        let err = load(&path).unwrap_err();
        assert!(
            err.to_string().contains("invalid vllm_role"),
            "Load() error = {err}, want invalid vllm_role"
        );
    }

    #[test]
    fn test_load_rejects_missing_host() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("config.yaml");
        fs::write(&path, "nodes:\n  - name: spark-01\n").unwrap();

        let err = load(&path).unwrap_err();
        assert!(err.to_string().contains("missing 'host'"));
    }

    #[test]
    fn test_parse_nodes_flag() {
        let nodes = parse_nodes_flag("spark-01=10.0.0.1, 10.0.0.2").unwrap();
        assert_eq!(nodes.len(), 2);
        assert_eq!(nodes[0].display(), "spark-01");
        assert_eq!(nodes[0].host, "10.0.0.1");
        assert_eq!(nodes[1].display(), "10.0.0.2");
        assert_eq!(nodes[1].host, "10.0.0.2");

        assert!(parse_nodes_flag("bad=").is_err());
        assert!(parse_nodes_flag(" , ").is_err());
    }

    #[test]
    fn test_durations_and_timeouts() {
        let mut cfg = Config::default();
        assert_eq!(cfg.poll_every(), Duration::from_secs(2));
        assert_eq!(cfg.scrape_timeout(), Duration::from_secs(8));
        assert_eq!(cfg.history_len(), 60);

        cfg.interval = "500ms".to_string();
        assert_eq!(cfg.poll_every(), Duration::from_millis(500));
        assert_eq!(cfg.scrape_timeout(), Duration::from_secs(5)); // clamped min 5s

        cfg.interval = "10s".to_string();
        assert_eq!(cfg.scrape_timeout(), Duration::from_secs(30)); // clamped max 30s

        cfg.timeout = "12s".to_string();
        assert_eq!(cfg.scrape_timeout(), Duration::from_secs(12));
    }
}
