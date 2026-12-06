//! `sparktop dashboard` subcommand: resolves configuration, starts background collector, and runs TUI.

use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use galaxy_tui_core::{DEFAULT_THEME, builtin_theme};

use crate::config::{
    Config, default_path, format_duration, load, parse_duration, parse_nodes_flag, resolve,
    search_paths,
};
use crate::metrics::{Collector, MockGenerator};
use crate::ui::UI;

/// Parsed CLI flags for `sparktop [dashboard]`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DashboardFlags {
    pub config_path: String,
    pub nodes: String,
    pub interval: Option<Duration>,
    pub theme: String,
    pub vllm_port: u16,
    pub mock: bool,
}

fn print_usage() {
    eprint!(
        "Usage of dashboard:\n  \
         -config string\n    \tpath to config file\n  \
         -interval duration\n    \tpoll interval (overrides config)\n  \
         -mock\n    \trun with synthetic DGX Spark (GB10) telemetry\n  \
         -nodes string\n    \tcomma-separated name=host pairs (overrides config nodes)\n  \
         -theme string\n    \ttheme name (overrides config file)\n  \
         -vllm-port int\n    \tscrape vLLM /metrics on this port (0 disables)\n"
    );
}

/// Parses `dashboard` command-line flags (supporting both single-dash and double-dash forms).
pub fn parse_dashboard_flags(args: &[String]) -> Result<DashboardFlags, i32> {
    let mut flags = DashboardFlags::default();
    let mut i = 0;

    while i < args.len() {
        let arg = &args[i];
        if arg == "-h" || arg == "--help" {
            print_usage();
            return Err(2);
        }
        if arg == "-mock" || arg == "--mock" || arg == "-mock=true" || arg == "--mock=true" {
            flags.mock = true;
            i += 1;
            continue;
        }
        if arg == "-mock=false" || arg == "--mock=false" {
            flags.mock = false;
            i += 1;
            continue;
        }

        let (key, inline_val) = match arg.split_once('=') {
            Some((k, v)) => (k, Some(v)),
            None => (arg.as_str(), None),
        };

        let mut next_val = || -> Result<String, i32> {
            if let Some(v) = inline_val {
                Ok(v.to_string())
            } else if let Some(v) = args.get(i + 1) {
                i += 1;
                Ok(v.clone())
            } else {
                eprintln!("flag needs an argument: {arg}");
                print_usage();
                Err(2)
            }
        };

        match key {
            "-config" | "--config" => {
                flags.config_path = next_val()?;
            }
            "-nodes" | "--nodes" => {
                flags.nodes = next_val()?;
            }
            "-interval" | "--interval" | "-refresh" | "--refresh" => {
                let raw = next_val()?;
                match parse_duration(&raw) {
                    Ok(d) => flags.interval = Some(d),
                    Err(e) => {
                        eprintln!("invalid value {raw:?} for flag {key}: {e}");
                        print_usage();
                        return Err(2);
                    }
                }
            }
            "-theme" | "--theme" => {
                flags.theme = next_val()?;
            }
            "-vllm-port" | "--vllm-port" => {
                let raw = next_val()?;
                match raw.parse::<u16>() {
                    Ok(p) => flags.vllm_port = p,
                    Err(e) => {
                        eprintln!("invalid value {raw:?} for flag {key}: {e}");
                        print_usage();
                        return Err(2);
                    }
                }
            }
            _ => {
                eprintln!("flag provided but not defined: {arg}");
                print_usage();
                return Err(2);
            }
        }
        i += 1;
    }

    Ok(flags)
}

/// Resolves and validates the effective `Config` from disk and CLI flag overrides.
pub fn resolve_dashboard_config(flags: &DashboardFlags) -> Result<Config, String> {
    let resolved = if flags.config_path.is_empty() {
        resolve()
    } else {
        flags.config_path.clone()
    };

    let mut cfg = if !resolved.is_empty() {
        load(&resolved).map_err(|e| e.to_string())?
    } else if !flags.nodes.is_empty() || flags.mock {
        Config::default()
    } else {
        return Err(format!(
            "no config file found in {:?}\n(create one at {}, or pass -config <file> or -nodes name=host,…)",
            search_paths(),
            default_path()
        ));
    };

    if !flags.nodes.is_empty() {
        let ns = parse_nodes_flag(&flags.nodes).map_err(|e| format!("-nodes: {e}"))?;
        cfg.nodes = ns;
    } else if flags.mock && cfg.nodes.is_empty() {
        let mock_gen = MockGenerator::new(Vec::new());
        cfg.nodes = mock_gen.nodes().to_vec();
    }

    if let Some(interval) = flags.interval
        && !interval.is_zero()
    {
        cfg.interval = format_duration(interval);
    }

    if cfg.nodes.is_empty() {
        return Err("no nodes configured".to_string());
    }

    if flags.vllm_port > 0 {
        for node in &mut cfg.nodes {
            node.vllm_port = flags.vllm_port;
        }
    }

    let mut chosen = if !flags.theme.is_empty() {
        flags.theme.clone()
    } else if !cfg.theme.is_empty() {
        cfg.theme.clone()
    } else {
        DEFAULT_THEME.to_string()
    };

    if builtin_theme(&chosen).is_none() {
        eprintln!("Warning: theme {chosen:?} not found, using default");
        chosen = DEFAULT_THEME.to_string();
    }
    cfg.theme = chosen;

    Ok(cfg)
}

/// Runs the live cluster dashboard and returns the process exit code.
pub fn dashboard(args: &[String]) -> i32 {
    let flags = match parse_dashboard_flags(args) {
        Ok(f) => f,
        Err(code) => return code,
    };

    if let Err(err) = run_dashboard(&flags) {
        eprintln!("sparktop: {err}");
        return 1;
    }
    0
}

fn run_dashboard(flags: &DashboardFlags) -> Result<(), String> {
    let cfg = resolve_dashboard_config(flags)?;
    let every = cfg.poll_every();
    let timeout = cfg.scrape_timeout();
    let nodes = cfg.nodes.clone();

    let mut app = UI::new(cfg, &nodes);
    let (snap_tx, snap_rx) = mpsc::channel();
    let (force_tx, force_rx) = mpsc::sync_channel::<()>(1);

    app.set_on_force_refresh(move || {
        let _ = force_tx.try_send(());
    });

    let is_mock = flags.mock;
    thread::spawn(move || {
        if is_mock {
            let mut mock_gen = MockGenerator::new(nodes);
            if snap_tx.send(mock_gen.next_snapshots()).is_err() {
                return;
            }
            loop {
                match force_rx.recv_timeout(every) {
                    Ok(()) | Err(mpsc::RecvTimeoutError::Timeout) => {
                        if snap_tx.send(mock_gen.next_snapshots()).is_err() {
                            return;
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => return,
                }
            }
        }
        let mut collector = Collector::new(nodes, timeout);
        if snap_tx.send(collector.collect()).is_err() {
            return;
        }
        loop {
            match force_rx.recv_timeout(every) {
                Ok(()) | Err(mpsc::RecvTimeoutError::Timeout) => {
                    if snap_tx.send(collector.collect()).is_err() {
                        return;
                    }
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
            }
        }
    });

    app.run(snap_rx).map_err(|e| e.to_string())
}
