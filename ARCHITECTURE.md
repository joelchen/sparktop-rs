# Sparktop-RS (`sparktop-rs`) System Architecture

> **Source Repository**: `galaxy-io/sparktop` (Go)
> **Rust Edition / MSRV**: Rust `2024` edition (`rustc 1.85+`)
> **Architectural Objectives**: A single `sparktop` binary and `sparktop_rs` library that scrapes Prometheus text exposition from `node_exporter`, NVIDIA `dcgm-exporter`, and vLLM `/metrics` over plain HTTP, turns counters into per-node rates, reconciles distributed vLLM workers, and renders a live DGX Spark (GB10) dashboard. Operational subcommands deploy, tear down, and probe the exporter stack. The Prometheus parser owns its samples with the standard library only.

---

## 1. Go-to-Rust Package & Module Mapping

`sparktop-rs` is one Cargo package. The library root is `src/lib.rs` (`sparktop_rs`); the binary is `src/main.rs` (`sparktop`). `lib.rs` also re-exports `exporters` as `deploy` and `ui` as `tui`.

| Go Package / File (`galaxy-io/sparktop`) | Responsibility in Go | Rust Module (`sparktop-rs`) |
|---|---|---|
| `cmd/sparktop/main.go` | Process entrypoint | `src/main.rs` — collects `std::env::args().skip(1)` and exits with `cli::dispatch` |
| `internal/cli/cli.go` | Subcommand router, usage text, bare-invocation dashboard | `cli` (`dispatch`, `print_usage`) |
| `internal/cli/dashboard.go` | Dashboard flags, config overrides, poll loop, TUI start | `cli::dashboard` (`DashboardFlags`, `parse_dashboard_flags`, `resolve_dashboard_config`, `dashboard`) |
| `internal/cli/deploy.go` | Upload compose file and `docker compose up -d` over SSH | `cli::deploy` (`deploy`) |
| `internal/cli/teardown.go` | `docker compose down`, optional remote directory removal | `cli::teardown` (`teardown`) |
| `internal/cli/health.go` | TCP plus `GET /metrics` probes on `:9100` and `:9400` | `cli::health` (`health`, `parse_health_spec`, `check_one`, `service_label`, `summarize`) |
| `internal/cli/ssh.go` | `ssh` subprocess wrappers | `cli::ssh` (`REMOTE_DIR`, `ssh_run`, `ssh_pipe`, `ssh_cmd`) |
| `internal/cli/version.go` | Version line | `cli::version` (`VERSION`, `COMMIT`, `BUILD_DATE`, `format_version`, `version`) |
| `internal/config/config.go` | YAML `Config` / `Node`, duration strings, vLLM roles, config search | `config` (`Config`, `Node`, `ConfigError`, `parse_duration`, `load`, `resolve`, `search_paths`, `parse_nodes_flag`) |
| `internal/exporters/compose.go` + `internal/exporters/docker-compose.yml` | Embedded exporter compose file | `exporters` (`COMPOSE_YAML`, `COMPOSE_YAML_STR`, `compose_yaml`) and `src/exporters/docker-compose.yml` |
| `internal/metrics/model.go` | Point-in-time host, GPU, and vLLM state | `metrics::model` (`GPU`, `Snapshot`) |
| `internal/metrics/parse.go` | Prometheus text exposition parser | `metrics::parse` (`Sample`, `Family`, `parse_text`, `parse_str`, `parse_line`, `parse_labels`) |
| `internal/metrics/collect.go` | Concurrent scrapes, rate deltas, DCGM aggregation, vLLM reconciliation | `metrics::collect` (`Collector`, `NodeState`, `collect`, `reconcile_inference`, `fill_host`, `fill_infer`, `parse_gpus`, `http_get_bytes`) |
| Dashboard `-mock` synthetic GB10 cluster, rendered through the same `Snapshot` path | Two-node sine-wave host, GPU, and vLLM samples on the live snapshot channel | `metrics::mock` (`MockGenerator`) |
| `internal/ui/ui.go` | Dashboard state, layout, health score, throttle badge, theme cycling, key loop | `ui` (`UI`, `NodeWidgets`, `Ring`, `health_score`, GB10 threshold constants) |
| `internal/ui/widgets.go` | Sparkline, KPI card, core heatmap, progress bar | `ui::widgets` (`Spark`, `SparkColorKind`, `CoreGrid`, `MetricCard`, `Trend`, `ProgressBar`) |

---

## 2. Rust Architecture & Dependency Graph

### 2.1 Module Dependency Graph

```mermaid
flowchart TD
    BIN["src/main.rs\n(sparktop binary)"]
    CLI["cli\n(dispatch)"]
    DASH["cli::dashboard"]
    DEPLOY["cli::deploy"]
    TEAR["cli::teardown"]
    HEALTH["cli::health"]
    SSH["cli::ssh"]
    VER["cli::version"]
    CFG["config\n(Config, Node, durations)"]
    EXP["exporters\n(embedded compose)"]
    COL["metrics::collect\n(Collector, HTTP, rates, vLLM reconcile)"]
    PARSE["metrics::parse\n(Family, Sample)"]
    MODEL["metrics::model\n(Snapshot, GPU)"]
    MOCK["metrics::mock\n(MockGenerator)"]
    UI["ui\n(UI, NodeWidgets, Ring)"]
    WID["ui::widgets\n(Spark, CoreGrid, MetricCard, ProgressBar)"]

    BIN --> CLI
    CLI --> DASH
    CLI --> DEPLOY
    CLI --> TEAR
    CLI --> HEALTH
    CLI --> SSH
    CLI --> VER

    DASH --> CFG
    DASH --> COL
    DASH --> MOCK
    DASH --> UI

    DEPLOY --> SSH
    DEPLOY --> EXP
    TEAR --> SSH
    HEALTH --> CFG
    HEALTH --> COL

    COL --> CFG
    COL --> PARSE
    COL --> MODEL
    MOCK --> CFG
    MOCK --> MODEL

    UI --> CFG
    UI --> MODEL
    UI --> WID
```

`metrics` is the public facade: it re-exports `Collector`, `NodeState`, `MockGenerator`, `GPU`, `Snapshot`, `Family`, `Sample`, and the scrape helpers. `cli::dashboard` and `cli::health` call that facade. The edges above follow the submodule `use` graph.

### 2.2 Directory Tree

```text
sparktop-rs/
├── Cargo.toml                        # package sparktop-rs, bin sparktop, lib sparktop_rs; edition 2024
├── ARCHITECTURE.md                   # System architecture and Go-to-Rust design reference
├── README.md                         # Operator guide: flags, config, keybindings, exporter lifecycle
├── LICENSE
├── docs/
│   └── sparktop-demo.gif
└── src/
    ├── main.rs                       # env args -> cli::dispatch -> process::exit
    ├── lib.rs                        # pub mod cli, config, exporters, metrics, ui; aliases deploy and tui
    ├── cli/
    │   ├── mod.rs                    # dispatch: dashboard (default), deploy, teardown, health, ssh, version, help
    │   ├── dashboard.rs              # DashboardFlags, config resolution, collector or mock thread, UI::run
    │   ├── deploy.rs                 # SSH upload of COMPOSE_YAML, docker compose pull && up -d
    │   ├── teardown.rs               # docker compose down; --purge removes ~/sparktop-exporters
    │   ├── health.rs                 # TCP connect + GET /metrics; summarize node vs DCGM bodies
    │   ├── ssh.rs                    # Command::new("ssh"): ssh_run, ssh_pipe, ssh_cmd; REMOTE_DIR
    │   └── version.rs                # option_env SPARKTOP_VERSION / SPARKTOP_COMMIT / SPARKTOP_BUILD_DATE
    ├── config/
    │   └── mod.rs                    # Config, Node, ConfigError, Go-style durations, YAML load, search paths
    ├── exporters/
    │   ├── mod.rs                    # include_bytes! / include_str! of the compose file
    │   └── docker-compose.yml        # prom/node-exporter:v1.8.2 :9100, dcgm-exporter:3.3.9-3.6.1 :9400
    ├── metrics/
    │   ├── mod.rs                    # re-exports collect, mock, model, parse
    │   ├── model.rs                  # GPU, Snapshot
    │   ├── parse.rs                  # Prometheus text parser (Sample, Family)
    │   ├── collect.rs                # thread::scope scrapes, NodeState deltas, reconcile_inference, HTTP/1.1
    │   └── mock.rs                   # MockGenerator: two-node GB10 + vLLM sine-wave snapshots
    └── ui/
        ├── mod.rs                    # UI event loop, node columns, cluster tok/s pane, health_score
        └── widgets.rs                # Spark, CoreGrid, MetricCard, Trend, ProgressBar, heat_color
```

There is no `tests/` directory. Every test is an inline `#[cfg(test)]` module.

---

## 3. Go-to-Rust Idiom, Memory & Concurrency Mapping

### 3.1 Per-node scrapes, the poll loop, and the TUI

| Go construct (`galaxy-io/sparktop`) | Rust idiom (`sparktop-rs`) | What it preserves |
|---|---|---|
| One goroutine per node inside a scrape, then a wait for every node | `std::thread::scope` in `Collector::collect`: each `NodeState` is mutably borrowed by one scoped thread running `collect_one` | Snapshots stay in configuration order. A panicked worker becomes `Snapshot::default()` through `JoinHandle::join().unwrap_or_default()`. The scope joins every thread before `reconcile_inference` runs. |
| Dashboard ticker plus a non-blocking "refresh now" signal | A background `std::thread` and two standard channels: `mpsc::channel` for `Vec<Snapshot>`, and `mpsc::sync_channel::<()>(1)` for force refresh | `force_rx.recv_timeout(poll_every)` treats a signal and a timeout the same way: take another sample. `try_send` drops extra refresh keypresses while a signal is already queued. Disconnect ends the thread. |
| `select` on the UI event loop and the latest metrics | `UI::event_loop` drains `Receiver::try_recv`, draws, then `crossterm::event::poll` for 50 ms | `q` / `Q` and Ctrl-C leave the loop. `r` / `R` calls the force-refresh callback. `t` / `T` calls `UI::cycle_theme` (`galaxy_tui_core::next_theme`). |
| Alternate-screen raw terminal | `enable_raw_mode`, `EnterAlternateScreen`, `CrosstermBackend`, then `disable_raw_mode` and `LeaveAlternateScreen` after the loop | Restore runs on both a clean quit and a draw or input error returned from `event_loop`. |

Live mode constructs `Collector::new(nodes, cfg.scrape_timeout())`. `--mock` constructs `MockGenerator` on that same thread and sends `next_snapshots()` on the same channel. `UI::run` is identical for both sources.

Each node scrape is three sequential HTTP GETs inside its worker: `Node::node_url` (`:9100/metrics`), `Node::gpu_url` (`:9400/metrics`), then `Node::vllm_url` when the port is non-zero and the role is not `worker`. A failed scrape stores the error string on `Snapshot` (`err`, `gpu_err`, or `infer_err`) and continues with the other endpoints. `up`, `gpu_up`, and `infer_up` record which endpoints returned HTTP 200.

### 3.2 Counter ownership and rate deltas

`NodeState` is owned by `Collector` and lives across polls. The first successful host scrape sets `have_prev` and stores cumulative counters; CPU percent, per-core util, and byte rates stay at zero until the next poll. The same pattern applies to vLLM via `vllm_have_prev`.

- Host CPU percent is `100 * (1 - Δidle / Δtotal)` over `node_cpu_seconds_total`, clamped to `0..=100` by `clampf`. Wall-clock `dt` is computed but the CPU ratio itself is counter-versus-counter.
- `per_core_util` repeats that ratio per `"cpu"` label. Keys sort by `less_index`: shorter labels first, so `"2"` orders before `"10"`.
- Network rx/tx and disk read/write rates are `nonneg(current - previous) / dt`. `nonneg` clamps a counter reset to zero. Only physical devices count: `is_physical_iface` drops `lo` and the prefixes `docker`, `veth`, `br-`, `virbr`, `cni`, `flannel`, `tap`, `tun`, `kube`. `is_physical_disk` drops `loop`, `ram`, `dm-`, `sr`, `fd`, `md`.
- vLLM generation and prompt tok/s use the same non-negative delta over `dt`. TTFT and ITL are window averages: `Δsum / Δcount * 1000` milliseconds, so a window with no new observations stays at `0`. Preemptions are the non-negative counter delta for the window, not a per-second rate.
- Inter-token latency reads `vllm:time_per_output_token_seconds_{sum,count}` when the count is non-zero, and otherwise `vllm:inter_token_latency_seconds_{sum,count}`. KV-cache percent reads `vllm:gpu_cache_usage_perc` and falls back to `vllm:kv_cache_usage_perc`, then scales the `0..=1` gauge by 100.

`Family` owns every sample. `parse_line` copies the metric name and each label key and value into `String`s inside `HashMap<String, String>`. Comment lines (`#`) and blank lines are skipped. A trailing timestamp is ignored: the value is the first whitespace-delimited token after the labels. `+Inf`, `Inf`, `-Inf`, and `NaN` become the matching `f64` values; `Family::sum` and `sum_where` skip non-finite values through `is_finite`.

### 3.3 Distributed vLLM reconciliation

`Collector::reconcile_inference` runs after every node thread has joined, and only when exactly one snapshot has `infer_up`.

- A node whose config role normalizes to `worker` never opens a vLLM URL. `collect_one` marks `infer_on` and `infer_worker` immediately. Reconciliation copies `infer_peer` and `infer_model` from the single server via `attach_infer_peer`.
- An `auto` peer becomes a worker when it is not already a server, a busy GPU is present (`GPU::util_pct >= INFER_WORKER_BUSY_PCT`, `5.0`), and either its configured endpoint failed with `"connection refused"` or it has no vLLM port while the server reports `req_running > 0`.
- `NodeState::infer_worker_detected` stays set after the first positive classification, so a later idle GPU sample keeps the worker label while the endpoint still refuses connections. An idle auto node that was never detected stays a failed endpoint.
- Nodes whose role is neither `auto` nor the explicit worker path are left unchanged by the auto detector. A successful `infer_up` clears `infer_worker_detected` on that index.

### 3.4 Errors, process status, and lint-enforced panic paths

- `config::ConfigError` (`thiserror`) is `Io`, `Parse { path, source: serde_yaml::Error }`, or `Validation(String)`. `load` requires a non-empty `host` and a `vllm_role` of `auto`, `server`, or `worker` (case-insensitive, trimmed).
- Scrape and dial failures are owned `String`s. `http_get_bytes` accepts only `http://`. Connection refused becomes `dial tcp {target}: connect: connection refused`. A timeout or `WouldBlock` becomes `dial tcp {target}: context deadline exceeded`. Non-200 responses become `HTTP {status}`.
- Subcommands return process codes: `0` on success, `1` when a deploy, teardown purge, health probe, dashboard runtime, or `ssh` command fails, and `2` for usage and flag errors. Root `help`, `-h`, and `--help` print top-level usage and return `0`. Unknown commands return `2`.
- `Cargo.toml` forbids `unsafe_code`. `src/lib.rs` and `src/main.rs` deny `clippy::unwrap_used` and `clippy::expect_used` outside tests (`#![cfg_attr(not(test), deny(...))]`).

### 3.5 Dashboard memory

`Ring` is a fixed `Vec<f64>` rotated left on each `push`, so the newest sample is always last. `NodeWidgets::new` sizes histories to `max(history, 256)`. `CoreGrid::update` keeps one `Vec<f64>` per logical CPU and zero-fills a newly seen core to the history length. `NodeWidgets::max_clock` remembers the highest observed SM clock per GPU index; `render_node` sets the `THROTTLING` badge when utilization is at least `THROTTLE_UTIL_PCT` (`80`) and the current SM clock is below `THROTTLE_CLOCK_FRAC` (`0.85`) of that peak. `health_score` starts at `100` and subtracts CPU, memory, root filesystem, load-versus-core-count, temperature, and throttle penalties, then clamps at `0`.

GB10 thresholds live on `ui`: temperature warn/crit `80` / `87` °C, power warn/crit/max `110` / `135` / `150` W, memory warn/crit `80` / `92` percent. Unified memory is one figure because the cards show host memory percent and GPU framebuffer from the same physical pool.

---

## 4. Core Rust Trait & Type Signatures

The crate defines no traits of its own. Widgets render through inherent `draw` methods. Generics at the boundaries are `print_usage<W: Write>`, `parse_text<R: BufRead>`, `Family::sum_where<F: Fn(&HashMap<String, String>) -> bool>`, `UI::set_on_force_refresh<F: Fn() + Send + Sync>`, and `UI`'s private `event_loop<B: Backend>`.

```rust
use std::collections::HashMap;
use std::io::{self, BufRead, Write};
use std::time::{Duration, Instant, SystemTime};

// config
pub enum ConfigError {
    Io(std::io::Error),
    Parse { path: String, source: serde_yaml::Error },
    Validation(String),
}

pub struct Node {
    pub name: String,
    pub host: String,
    pub node_port: u16,   // 0 -> 9100
    pub gpu_port: u16,    // 0 -> 9400
    pub vllm_port: u16,   // 0 disables scraping
    pub vllm_role: String, // "auto" | "server" | "worker"
}

pub struct Config {
    pub interval: String,
    pub timeout: String,
    pub history: usize,
    pub theme: String,
    pub nodes: Vec<Node>,
}

impl Config {
    pub fn poll_every(&self) -> Duration;      // parsed interval, minimum 250ms, else 2s
    pub fn scrape_timeout(&self) -> Duration;  // explicit timeout, else clamp(4 * poll, 5s, 30s)
    pub const fn history_len(&self) -> usize;  // 60 when history <= 1
}

pub fn parse_duration(input: &str) -> Result<Duration, String>;
pub fn load(path: impl AsRef<std::path::Path>) -> Result<Config, ConfigError>;
pub fn parse_nodes_flag(s: &str) -> Result<Vec<Node>, ConfigError>;

// metrics::parse
pub struct Sample {
    pub labels: HashMap<String, String>,
    pub value: f64,
}
pub struct Family(pub HashMap<String, Vec<Sample>>);

impl Family {
    pub fn samples(&self, name: &str) -> &[Sample];
    pub fn first(&self, name: &str) -> Option<f64>;
    pub fn sum(&self, name: &str) -> f64;
    pub fn sum_where<F>(&self, name: &str, pred: F) -> f64
    where
        F: Fn(&HashMap<String, String>) -> bool;
}

pub fn parse_text<R: BufRead>(reader: R) -> io::Result<Family>;
pub fn parse_line(line: &str) -> Option<(String, Sample)>;

// metrics::model
pub struct GPU {
    pub index: String,
    pub model: String,
    pub util_pct: f64,
    pub mem_used_b: f64,
    pub mem_total_b: f64,
    pub temp_c: f64,
    pub power_w: f64,
    pub sm_clock_mhz: f64,
}

pub struct Snapshot {
    pub name: String,
    pub when: SystemTime,
    pub up: bool,
    pub gpu_up: bool,
    pub err: String,
    pub gpu_err: String,
    pub ncpu: usize,
    pub cpu_pct: f64,
    pub per_core_util: Vec<f64>,
    pub load1: f64,
    pub mem_total_b: f64,
    pub mem_used_b: f64,
    pub mem_used_pct: f64,
    pub root_fs_pct: f64,
    pub uptime: Duration,
    pub net_rx_bps: f64,
    pub net_tx_bps: f64,
    pub disk_r_bps: f64,
    pub disk_w_bps: f64,
    pub gpus: Vec<GPU>,
    pub infer_on: bool,
    pub infer_up: bool,
    pub infer_err: String,
    pub infer_worker: bool,
    pub infer_peer: String,
    pub infer_model: String,
    pub req_running: f64,
    pub req_waiting: f64,
    pub kv_cache_pct: f64,
    pub gen_tok_per_sec: f64,
    pub prompt_tok_per_sec: f64,
    pub ttft_ms: f64,
    pub itl_ms: f64,
    pub preemptions: f64,
}

// metrics::collect
pub const INFER_WORKER_BUSY_PCT: f64 = 5.0;

pub struct NodeState {
    pub cfg: Node,
    pub have_prev: bool,
    pub prev_time: Instant,
    pub cpu_total: f64,
    pub cpu_idle: f64,
    pub core_total: HashMap<String, f64>,
    pub core_idle: HashMap<String, f64>,
    pub net_rx: f64,
    pub net_tx: f64,
    pub disk_r: f64,
    pub disk_w: f64,
    pub vllm_have_prev: bool,
    pub vllm_prev_time: Instant,
    pub prev_gen_tok: f64,
    pub prev_prompt_tok: f64,
    pub prev_ttft_sum: f64,
    pub prev_ttft_count: f64,
    pub prev_itl_sum: f64,
    pub prev_itl_count: f64,
    pub prev_preempt: f64,
    pub infer_worker_detected: bool,
}

pub struct Collector {
    pub timeout: Duration,
    pub states: Vec<NodeState>,
}

impl Collector {
    pub fn new(nodes: Vec<Node>, timeout: Duration) -> Self;
    pub fn collect(&mut self) -> Vec<Snapshot>;
    pub fn reconcile_inference(&mut self, snaps: &mut [Snapshot]);
}

pub fn http_get_bytes(
    url: &str,
    timeout: Duration,
    max_bytes: usize,
) -> Result<(u16, String, Vec<u8>), String>;

// metrics::mock
pub struct MockGenerator { /* nodes, tick */ }
impl MockGenerator {
    pub fn new(nodes: Vec<Node>) -> Self;
    pub fn nodes(&self) -> &[Node];
    pub fn next_snapshots(&mut self) -> Vec<Snapshot>;
}

// cli
pub struct DashboardFlags {
    pub config_path: String,
    pub nodes: String,
    pub interval: Option<Duration>,
    pub theme: String,
    pub vllm_port: u16,
    pub mock: bool,
}

pub fn dispatch(args: &[String]) -> i32;
pub fn print_usage<W: Write>(w: &mut W) -> io::Result<()>;

// ui::widgets
pub enum SparkColorKind { Threshold, FlatAccent, FlatSuccess }
pub enum Trend { Neutral, Up, Down }

pub struct Spark { /* values, max_val, label, current, unit, warn, crit, color_kind */ }
pub struct CoreGrid { pub cores: Vec<Vec<f64>> }
pub struct MetricCard { /* label, unit, value, sparkline, thresholds, trend */ }
pub struct ProgressBar { pub progress: f64, pub show_percentage: bool }

impl Spark {
    pub fn draw(&self, buf: &mut ratatui::buffer::Buffer, area: ratatui::layout::Rect, theme: &galaxy_tui_core::ParsedTheme);
}
// CoreGrid, MetricCard, and ProgressBar expose the same draw signature.

// ui
pub struct Ring { pub v: Vec<f64> }
pub struct NodeWidgets { /* MetricCards, CoreGrid, Sparks, Rings, max_clock */ }
pub struct UI {
    pub cfg: Config,
    pub nodes: Vec<NodeWidgets>,
    pub cluster_tok: Spark,
    pub theme_name: String,
    pub theme: galaxy_tui_core::ParsedTheme,
    /* on_force: Option<Box<dyn Fn() + Send + Sync>> */
}

impl UI {
    pub fn new(cfg: Config, nodes: &[Node]) -> Self;
    pub fn set_on_force_refresh<F>(&mut self, func: F)
    where
        F: Fn() + Send + Sync + 'static;
    pub fn cycle_theme(&mut self);
    pub fn render(&mut self, snaps: &[Snapshot]);
    pub fn run(&mut self, rx: std::sync::mpsc::Receiver<Vec<Snapshot>>) -> io::Result<()>;
}

pub fn health_score(s: &Snapshot, max_temp: f64, throttling: bool) -> f64;
```

DCGM fields consumed by `parse_gpus` are `DCGM_FI_DEV_GPU_UTIL`, `DCGM_FI_DEV_FB_USED`, `DCGM_FI_DEV_FB_FREE`, `DCGM_FI_DEV_FB_TOTAL`, `DCGM_FI_DEV_GPU_TEMP`, `DCGM_FI_DEV_POWER_USAGE`, and `DCGM_FI_DEV_SM_CLOCK`. Framebuffer samples are mebibytes and are stored as bytes (`value * 1024 * 1024`). `FB_TOTAL` wins when present; otherwise total memory is used plus free.

---

## 5. Metrics Protocol, CLI & Exporter Stack

1. **Prometheus text exposition over HTTP/1.1.** `http_get_bytes` opens a `TcpStream` with `connect_timeout`, sets read and write timeouts, and sends:

   `GET {path} HTTP/1.1` with `Host`, `User-Agent: sparktop/0.1`, `Accept: */*`, and `Connection: close`.

   The body is read from `Content-Length`, from chunked transfer encoding, or until the peer closes, and is capped at `max_bytes`. `scrape_url` uses a 4 MiB cap (`4 << 20`) and parses only status `200`. `health` uses a 256 KiB cap. The parser implements the text exposition line shape the exporters and vLLM emit: metric name, optional `{label="value"}` with `\\`, `\"`, `\n`, and `\t` escapes, then a float. Histogram and summary samples are ordinary named series (`_sum`, `_count`, `_total`); nothing in the parser special-cases those suffixes.

2. **CLI.** `dispatch` sends an empty argument list, or any first argument that is empty or starts with `-`, to `dashboard`, except that the first argument `help`, `-h`, or `--help` prints top-level usage. Named commands are `dashboard`, `deploy`, `teardown`, `health`, `ssh`, and `version` (also `-v` / `--version`).

   Dashboard flags accept `-flag` and `--flag`, including `key=value`. The set is `-config`, `-nodes` (`name=host` or bare `host`, comma-separated), `-interval` (alias `-refresh`, Go duration), `-theme`, `-vllm-port`, and `-mock` (`true` / `false`). Flag values override the file. An unknown theme name warns and falls back to `galaxy_tui_core::DEFAULT_THEME`. An empty node list with `--mock` uses `MockGenerator::new`'s built-in pair: `spark-01` (`vllm_role: server`, port 8000) and `spark-02` (`worker`).

   `deploy` and `teardown` take one or more SSH targets. `teardown` accepts `-purge` / `--purge`. `health` accepts `-timeout` (default 3s) and specs `[user@]host[:port]`. A bare host probes ports 9100 (`node`) and 9400 (`gpu`). `summarize` looks for `node_cpu_seconds_total` or `DCGM_FI_DEV_GPU_UTIL`. `ssh` runs the system `ssh` binary against the remaining arguments.

3. **Configuration file.** `resolve` returns the first existing path from `search_paths`:

   1. `$XDG_CONFIG_HOME/sparktop/config.yaml`, or `~/.config/sparktop/config.yaml` when `XDG_CONFIG_HOME` is unset (`default_path`).
   2. `$XDG_CONFIG_HOME/sparkmon/config.yaml` when `XDG_CONFIG_HOME` is set.
   3. `~/.sparktop/config.yaml`.
   4. `~/.config/sparkmon/config.yaml`.
   5. `~/.sparkmon/config.yaml`.
   6. `./config.yaml`.

   YAML fields are `interval` (default `"2s"`), `timeout`, `history` (default `60`), `theme`, and `nodes[]` with `name`, `host`, `node_port`, `gpu_port`, `vllm_port`, and `vllm_role`. `parse_duration` accepts `ns`, `us` / `µs` / `μs`, `ms`, `s`, `m`, and `h`, including compound values such as `1m30s`. Negative durations are rejected. `poll_every` treats a parsed interval below 250 ms, or an unparsable interval, as 2 seconds.

4. **Embedded exporter stack.** `exporters::COMPOSE_YAML` is the compile-time bytes of `src/exporters/docker-compose.yml`. `deploy` creates `~/sparktop-exporters` (`cli::ssh::REMOTE_DIR`), pipes those bytes to `docker-compose.yml` through `ssh_pipe`, then runs `docker compose pull --quiet && docker compose up -d` and `docker compose ps`. The compose file defines:

   - `prom/node-exporter:v1.8.2` as `sparktop-node-exporter`, `network_mode: host`, `pid: host`, root filesystem mounted read-only at `/host`.
   - `nvcr.io/nvidia/k8s/dcgm-exporter:3.3.9-3.6.1-ubuntu22.04` as `sparktop-dcgm-exporter`, `network_mode: host`, `DCGM_EXPORTER_LISTEN=:9400`, `DCGM_EXPORTER_KUBERNETES=false`, and an NVIDIA GPU device reservation (`capabilities: [gpu, utility]`).

   vLLM is not part of the compose file. The dashboard scrapes whatever already serves `/metrics` on `vllm_port`.

5. **Version string.** `format_version` prints `sparktop {version}`, and when `SPARKTOP_COMMIT` is set appends ` ({commit})` or ` ({commit}, {build_date})`. Unset compile-time env values are `dev` and empty strings.

---

## 6. Testing & Verification Strategy

Tests are inline `#[cfg(test)]` modules. `tempfile` is the only dev-dependency. `proptest` and `testcontainers` are not used. There is no CI workflow in this package.

1. **`metrics` (`src/metrics/mod.rs`).** `test_parse_text` and `test_parse_gpus` parse a fixture exposition: CPU sums, physical-interface filtering, and one GB10 GPU whose framebuffer mebibytes become bytes. `test_physical_filters` covers interface and disk name prefixes. Four `reconcile_inference` tests cover a busy connection-refused worker that stays labeled while idle, an idle auto peer that stays failed, an unconfigured busy peer while the server has running requests, and an explicit idle `worker` role that still receives `infer_peer`. `test_http_collector_and_vllm_deltas` binds three `127.0.0.1:0` listeners, serves two HTTP/1.1 polls, and checks host CPU percent, generation and prompt tok/s, TTFT `250` ms, ITL `20` ms, and preemption delta `2`.

2. **`config` (`src/config/mod.rs`).** Worker role normalization clears `vllm_url`. `load` against a `tempfile` directory rejects `vllm_role: leader` and a node with no `host`. `parse_nodes_flag` accepts `name=host` and a bare host. Duration tests check the default 2 s poll, the `max(5s, 4 × interval)` timeout clamped to 30 s, and an explicit `timeout: 12s`.

3. **`cli` (`src/cli/mod.rs`).** Dispatch tests expect exit `0` for `help`, `--help`, and `version`, and exit `2` for an unknown command and for `deploy`, `teardown`, and `health` with no targets. `parse_health_spec` maps a bare host to ports 9100 and 9400, and `user@host:9400` to that single port. `summarize` matches the DCGM and node metric names. Dashboard flag parsing covers single-dash and `--interval=1s` forms, then `resolve_dashboard_config` applies the vLLM port and theme onto both nodes. `test_health_check_one_against_local_server` answers `GET /metrics` from a local `TcpListener`.

4. **`ui` (`src/ui/mod.rs`).** `test_cluster_inference_uses_shared_throughput_pane` feeds a server snapshot at 74 tok/s plus a worker `(via server)` and checks the shared pane height and aligned core rows. `test_health_score_and_throttling` records a 2500 MHz peak and then an 1800 MHz sample at 95% util and 88 °C, expecting the `THROTTLING` badge and health progress `0.55`. `test_mock_generator_and_full_frame_draw_and_theme_cycling` builds `MockGenerator::new(Vec::new())` (two nodes), cycles `tokyonight-night` to `tokyonight-storm`, and draws a full frame on `ratatui::backend::TestBackend` at 160×50.

5. **`exporters` (`src/exporters/mod.rs`).** `test_embedded_compose_contains_exporters` checks both image references, both container names, and that `COMPOSE_YAML` equals `compose_yaml().as_bytes()`.

6. **Static analysis.** `[lints.rust]` sets `unsafe_code = "forbid"`. `[lints.clippy]` warns on `all` and `pedantic` (priority `-1`) and denies `unwrap_used` and `expect_used`. The same two lints are denied again on the library and binary crates outside `cfg(test)`. Test modules locally allow `unwrap_used` and `expect_used`; `metrics` and `ui` tests also allow `float_cmp`. Clippy allows that are set in `Cargo.toml` include `module_name_repetitions`, `missing_errors_doc`, `missing_panics_doc`, `must_use_candidate`, `return_self_not_must_use`, `similar_names`, `too_many_lines`, `struct_excessive_bools`, `needless_pass_by_value`, `duration_suboptimal_units`, `doc_markdown`, `cast_possible_truncation`, `cast_sign_loss`, `cast_precision_loss`, `cast_possible_wrap`, `implicit_hasher`, and `too_many_arguments`.
