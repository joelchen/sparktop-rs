<div align="center">

# sparktop (`sparktop-rs`)

**A DGX Spark TUI that takes the heat — written in Rust (`2024 edition`).**

[![Release](https://img.shields.io/github/v/release/galaxy-io/sparktop)](https://github.com/galaxy-io/sparktop/releases)
[![License](https://img.shields.io/github/license/galaxy-io/sparktop)](https://github.com/galaxy-io/sparktop/blob/main/LICENSE)
[![Rust: 2024 Edition](https://img.shields.io/badge/rust-2024_edition-orange.svg)](Cargo.toml)
[![Ask DeepWiki](https://img.shields.io/badge/DeepWiki-Ask-7B3FE4)](https://deepwiki.com/galaxy-io/sparktop)

A terminal dashboard for small **NVIDIA DGX Spark** clusters - host, GPU, and
**vLLM inference** metrics for every node, live. No Prometheus, no Grafana,
no browser.

![sparktop demo](docs/sparktop-demo.gif)

</div>

`sparktop-rs` is a complete Rust (`2024 edition`) port of [galaxy-io/sparktop](https://github.com/galaxy-io/sparktop), built with [`ratatui`](https://ratatui.rs), [`crossterm`](https://crates.io/crates/crossterm), and [`galaxy-tui-core`](https://github.com/joelchen/modules-rs/crates/galaxy-tui-core). Inspired by [paul-aviles/NVIDIA-DGX-Spark-Dashboard](https://github.com/paul-aviles/NVIDIA-DGX-Spark-Dashboard).

## Features

### Cluster at a glance
- Top bar aggregates the fleet: nodes up, GPU count, total power draw, peak GPU temperature
- Per-node **health score** (0-100) folding in CPU, memory, disk, thermal, and throttle pressure
- Nodes that stop responding flip to `DOWN` with the error and recover automatically - outages render as dips in the timelines, not blank charts

### GPU, tuned to the GB10
- 2×2 KPI cards - **util, temp, power, unified memory %** - each with a trend arrow and a full-width sparkline, thresholds tuned to the GB10 envelope (temp warns at 80 °C, power at 110 W, memory at 80 %)
- A red **`THROTTLING`** badge when a busy GPU's SM clock sags below its observed peak - the tell for thermal/power throttling
- Memory is shown once, unified: on GB10, "VRAM" and system RAM are the same physical LPDDR5X pool

### vLLM serving
- Served model, **running/waiting** request counts (waiting turns yellow: backpressure), **KV-cache %**, and live **generation tok/s** in one cluster-wide block-area chart
- Distributed clusters are recognized: worker nodes are labeled separately and point to the server supplying cluster-wide metrics instead of showing a false connection error
- A latency detail line derived from vLLM's histograms, averaged over each poll window:
  - **TTFT** - time-to-first-token, what a user feels before streaming starts
  - **ITL** - inter-token latency, the streaming smoothness
  - **prefill tok/s** - prompt-ingest load
  - **preemptions** - anything above zero means the KV cache is thrashing

### Host
- **Core × time heatmap** - every core's utilization history in one dense half-block (`▀`) map (idle fades to the background, load walks green → yellow → red)
- Host pressure line: CPU %, load vs. core count, root filesystem %
- **Network rx/tx** and **disk read/write** as stacked block-bar bands with live rates

### Zero infrastructure
- Scrapes `node_exporter`, NVIDIA `dcgm-exporter`, and vLLM's `/metrics` over plain HTTP
- Built-in `deploy` / `teardown` / `health` subcommands manage the exporter containers over SSH
- Built-in `--mock` mode simulates a live multi-node GB10 + vLLM cluster
- 26 built-in themes, switchable at runtime (`t`)

## Installation

### From source (Cargo)

Needs Rust `1.85+` (`2024 edition`). Builds anywhere — your workstation, or one of the Spark nodes:

```bash
git clone https://github.com/galaxy-io/sparktop.git
cd sparktop-rs
cargo build --release
# → ./target/release/sparktop
```

### Homebrew (macOS & Linux)

```bash
brew install --cask galaxy-io/tap/sparktop
```

## Quick start

### 1. Run the exporters on each DGX Spark node

These are the only things that run *on* the nodes (two small containers).
Prereqs per node: Docker + Compose plugin, and the NVIDIA Container Toolkit
(DGX OS ships with it; verify with `docker run --rm --gpus all ubuntu nvidia-smi`).

From your workstation:

```bash
sparktop deploy me@spark-01 me@spark-02
```

This SSHes to each target, uploads the embedded `docker-compose.yml`
(`src/exporters/docker-compose.yml` in this repo), pulls the images, and brings the stack up. Then check reachability:

```bash
sparktop health spark-01 spark-02
```

Tear it down later with `sparktop teardown me@spark-01 me@spark-02`
(add `--purge` to also remove `~/sparktop-exporters` on each node).

### 2. Run the dashboard

No config file needed to try it:

```bash
sparktop -nodes spark-01=192.168.1.101,spark-02=192.168.1.102
# serving LLMs? add the vLLM metrics port:
sparktop -nodes spark-01=192.168.1.101,spark-02=192.168.1.102 -vllm-port 8000
# or preview with synthetic GB10 + vLLM telemetry:
sparktop --mock
```

For everyday use, create `~/.config/sparktop/config.yaml` and run `sparktop`.

## Usage

### Keybindings

| Key | Action |
|-----|--------|
| `r` | Refresh now |
| `t` | Cycle theme (26 built-in themes) |
| `q` / `Ctrl-C` | Quit |

### Flags

Each flag overrides the config file (both `-flag` and `--flag` forms are supported):

| Flag | Description |
|------|-------------|
| `-config <file>` | Explicit config file path |
| `-nodes name=host,…` | Comma-separated node list |
| `-interval 2s` | Poll cadence |
| `-theme <name>` | Theme name |
| `-vllm-port 8000` | Scrape vLLM `/metrics` on this port; active distributed workers are detected automatically |
| `-mock` | Run with synthetic GB10 & vLLM cluster telemetry |

## Configuration

`sparktop` looks for a config file in this order; the first that exists wins:

1. `-config <path>` (explicit override)
2. `$XDG_CONFIG_HOME/sparktop/config.yaml`
3. `~/.config/sparktop/config.yaml`  ← recommended
4. `~/.sparktop/config.yaml`         ← legacy
5. `./config.yaml`                   ← dev convenience

Schema:

```yaml
interval: 1s              # poll cadence; 1s is fine over a LAN/Tailscale
timeout: 10s              # per-scrape budget (default: max(5s, 4×interval), ≤30s)
history: 60               # minimum points kept per chart (charts keep at least a screenful)
theme: tokyonight-night   # optional; any of the 26 built-in themes
nodes:
  - name: spark-01
    host: 192.168.1.101
    vllm_port: 8000       # scrape vLLM /metrics: tok/s, queue depth, KV-cache, latency
    vllm_role: server     # optional; prevents this endpoint being mistaken for a worker
  - name: spark-02
    host: 192.168.1.102
    vllm_role: worker     # distributed worker; it does not expose /metrics itself
    # node_port: 9100     # override if the exporters aren't on the defaults
    # gpu_port: 9400
```

## CLI

`sparktop` is one binary with subcommands; the dashboard runs by default.

```text
sparktop                              # dashboard (= sparktop dashboard)
sparktop deploy   me@spark-01 ...     # upload + bring up the exporter stack
sparktop teardown me@spark-01 ...     # stop the stack (--purge removes ~/sparktop-exporters)
sparktop health   spark-01 ...        # probe TCP + /metrics on :9100 and :9400
sparktop version
sparktop help
```

## Architecture

For a deep dive into the crate layout, Go-to-Rust design mappings, and core traits, see [ARCHITECTURE.md](./ARCHITECTURE.md).

## Module layout

| Path | What it is |
|---|---|
| `src/main.rs` | Binary entrypoint (subcommand router) |
| `src/cli/` | Subcommands: `dashboard`, `deploy`, `teardown`, `health`, `ssh`, `version` |
| `src/config/` | Config file + CLI flag & Go duration parsing |
| `src/metrics/` | Concurrent HTTP scraper + zero-dependency Prometheus text parser + per-node rate deltas & vLLM reconciliation |
| `src/ui/` | `ratatui` + `galaxy-tui-core` dashboard (`MetricCard`, `CoreGrid`, `Spark`) |
| `src/exporters/docker-compose.yml` | `node_exporter` + `dcgm-exporter` stack embedded at compile time |

## Acknowledgments

- [`ratatui`](https://ratatui.rs) & [`galaxy-tui-core`](https://github.com/joelchen/modules-rs/crates/galaxy-tui-core) - Terminal UI framework & theme system
- [paul-aviles/NVIDIA-DGX-Spark-Dashboard](https://github.com/paul-aviles/NVIDIA-DGX-Spark-Dashboard) - The original inspiration
- [`node_exporter`](https://github.com/prometheus/node_exporter) and [`dcgm-exporter`](https://github.com/NVIDIA/dcgm-exporter) - The metrics sources
