//! Data structures representing point-in-time host, GPU, and vLLM inference telemetry.

use std::time::{Duration, SystemTime};

/// One GPU as reported by `dcgm-exporter`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct GPU {
    /// The `"gpu"` label, e.g. `"0"`.
    pub index: String,
    /// The `"modelName"` label, e.g. `"NVIDIA GB10"`.
    pub model: String,
    /// Utilization percentage (`0.0..=100.0`).
    pub util_pct: f64,
    /// Framebuffer bytes in use.
    pub mem_used_b: f64,
    /// Total framebuffer bytes (`used + free`, or `FB_TOTAL` if exported).
    pub mem_total_b: f64,
    /// GPU temperature in degrees Celsius.
    pub temp_c: f64,
    /// Power draw in Watts.
    pub power_w: f64,
    /// SM clock frequency in MHz.
    pub sm_clock_mhz: f64,
}

/// A point-in-time view of one DGX Spark node.
#[derive(Debug, Clone, PartialEq)]
pub struct Snapshot {
    pub name: String,
    pub when: SystemTime,

    // Reachability
    /// `node_exporter` responded.
    pub up: bool,
    /// `dcgm-exporter` responded.
    pub gpu_up: bool,
    /// `node_exporter` scrape error, if any.
    pub err: String,
    /// `dcgm-exporter` scrape error, if any.
    pub gpu_err: String,

    // Host metrics (from node_exporter)
    pub ncpu: usize,
    /// `0.0..=100.0`, derived from `node_cpu_seconds_total` deltas.
    pub cpu_pct: f64,
    /// `0.0..=100.0` per logical CPU, indexed in numeric `cpu` label order.
    pub per_core_util: Vec<f64>,
    pub load1: f64,
    pub mem_total_b: f64,
    pub mem_used_b: f64,
    /// `0.0..=100.0`
    pub mem_used_pct: f64,
    /// `0.0..=100.0`, `"/"` filesystem usage percentage.
    pub root_fs_pct: f64,
    pub uptime: Duration,
    /// Sum over physical network interfaces, derived bytes/sec.
    pub net_rx_bps: f64,
    pub net_tx_bps: f64,
    /// Sum over physical disks, derived bytes/sec.
    pub disk_r_bps: f64,
    pub disk_w_bps: f64,

    // GPU metrics (from dcgm-exporter)
    pub gpus: Vec<GPU>,

    // Inference workload (from vLLM /metrics)
    /// Inference monitoring applies to this server or worker.
    pub infer_on: bool,
    /// vLLM `/metrics` responded.
    pub infer_up: bool,
    /// vLLM scrape error, if any.
    pub infer_err: String,
    /// Node participates as a distributed vLLM worker.
    pub infer_worker: bool,
    /// Server node supplying cluster-wide vLLM metrics.
    pub infer_peer: String,
    /// Served model name.
    pub infer_model: String,
    /// Requests currently decoding.
    pub req_running: f64,
    /// Requests queued (backpressure when `> 0`).
    pub req_waiting: f64,
    /// `0.0..=100.0`, GPU KV-cache occupancy.
    pub kv_cache_pct: f64,
    /// Generation (decode) throughput, derived from counter.
    pub gen_tok_per_sec: f64,
    /// Prompt (prefill) throughput, derived from counter.
    pub prompt_tok_per_sec: f64,
    /// Average time-to-first-token this window in ms (`0` = no requests started).
    pub ttft_ms: f64,
    /// Average inter-token latency this window in ms (`0` = no decode steps).
    pub itl_ms: f64,
    /// Requests preempted this window (KV-cache pressure tell).
    pub preemptions: f64,
}

impl Default for Snapshot {
    fn default() -> Self {
        Self {
            name: String::new(),
            when: SystemTime::now(),
            up: false,
            gpu_up: false,
            err: String::new(),
            gpu_err: String::new(),
            ncpu: 0,
            cpu_pct: 0.0,
            per_core_util: Vec::new(),
            load1: 0.0,
            mem_total_b: 0.0,
            mem_used_b: 0.0,
            mem_used_pct: 0.0,
            root_fs_pct: 0.0,
            uptime: Duration::ZERO,
            net_rx_bps: 0.0,
            net_tx_bps: 0.0,
            disk_r_bps: 0.0,
            disk_w_bps: 0.0,
            gpus: Vec::new(),
            infer_on: false,
            infer_up: false,
            infer_err: String::new(),
            infer_worker: false,
            infer_peer: String::new(),
            infer_model: String::new(),
            req_running: 0.0,
            req_waiting: 0.0,
            kv_cache_pct: 0.0,
            gen_tok_per_sec: 0.0,
            prompt_tok_per_sec: 0.0,
            ttft_ms: 0.0,
            itl_ms: 0.0,
            preemptions: 0.0,
        }
    }
}

impl Snapshot {
    /// Returns the number of GPUs reported across the node.
    pub const fn up_gpus(&self) -> usize {
        self.gpus.len()
    }
}
