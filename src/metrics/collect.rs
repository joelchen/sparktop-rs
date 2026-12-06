//! Concurrent HTTP scraper, counter-to-rate delta calculator, and distributed vLLM reconciler.

use std::collections::{HashMap, HashSet};
use std::io::{self, BufRead, BufReader, Cursor, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use crate::config::{Node, VLLM_ROLE_AUTO, VLLM_ROLE_WORKER};
use crate::metrics::model::{GPU, Snapshot};
use crate::metrics::parse::{Family, parse_text};

/// Minimum GPU utilization (`%`) to consider a peer GPU actively working during
/// automatic distributed vLLM worker inference.
pub const INFER_WORKER_BUSY_PCT: f64 = 5.0;

/// Per-node state tracking previous counter values to compute rates and windowed averages.
#[derive(Debug, Clone)]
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

    // vLLM counter state for throughput rates and windowed latency averages
    pub vllm_have_prev: bool,
    pub vllm_prev_time: Instant,
    pub prev_gen_tok: f64,
    pub prev_prompt_tok: f64,
    pub prev_ttft_sum: f64,
    pub prev_ttft_count: f64,
    pub prev_itl_sum: f64,
    pub prev_itl_count: f64,
    pub prev_preempt: f64,

    // Sticky after positive detection so a worker does not disappear during a
    // momentary idle GPU sample.
    pub infer_worker_detected: bool,
}

impl NodeState {
    pub fn new(cfg: Node) -> Self {
        let now = Instant::now();
        Self {
            cfg,
            have_prev: false,
            prev_time: now,
            cpu_total: 0.0,
            cpu_idle: 0.0,
            core_total: HashMap::new(),
            core_idle: HashMap::new(),
            net_rx: 0.0,
            net_tx: 0.0,
            disk_r: 0.0,
            disk_w: 0.0,
            vllm_have_prev: false,
            vllm_prev_time: now,
            prev_gen_tok: 0.0,
            prev_prompt_tok: 0.0,
            prev_ttft_sum: 0.0,
            prev_ttft_count: 0.0,
            prev_itl_sum: 0.0,
            prev_itl_count: 0.0,
            prev_preempt: 0.0,
            infer_worker_detected: false,
        }
    }
}

/// Scrapes a fixed set of DGX Spark nodes concurrently.
#[derive(Debug, Clone)]
pub struct Collector {
    pub timeout: Duration,
    pub states: Vec<NodeState>,
}

impl Collector {
    /// Builds a `Collector` for the given nodes. `timeout` bounds each HTTP scrape.
    pub fn new(nodes: Vec<Node>, timeout: Duration) -> Self {
        let timeout = if timeout.is_zero() {
            Duration::from_secs(3)
        } else {
            timeout
        };
        let states = nodes.into_iter().map(NodeState::new).collect();
        Self { timeout, states }
    }

    /// Scrapes every node concurrently and returns one `Snapshot` per node in configuration order.
    pub fn collect(&mut self) -> Vec<Snapshot> {
        let timeout = self.timeout;
        let mut snaps: Vec<Snapshot> = thread::scope(|s| {
            let handles: Vec<_> = self
                .states
                .iter_mut()
                .map(|st| s.spawn(move || collect_one(st, timeout)))
                .collect();
            handles
                .into_iter()
                .map(|h| h.join().unwrap_or_default())
                .collect()
        });
        self.reconcile_inference(&mut snaps);
        snaps
    }

    /// Recognizes the distributed-vLLM layout where the API server alone exposes `/metrics`
    /// and its GPU workers have no HTTP listener.
    pub fn reconcile_inference(&mut self, snaps: &mut [Snapshot]) {
        let mut server_idx: Option<usize> = None;
        let mut servers = 0usize;
        for (i, snap) in snaps.iter().enumerate() {
            if snap.infer_up {
                if let Some(st) = self.states.get_mut(i) {
                    st.infer_worker_detected = false;
                }
                server_idx = Some(i);
                servers += 1;
            }
        }

        let Some(server) = server_idx.filter(|_| servers == 1) else {
            return;
        };

        let server_snap = snaps[server].clone();
        for (i, snap) in snaps.iter_mut().enumerate() {
            if i == server || !snap.infer_worker {
                continue;
            }
            attach_infer_peer(snap, &server_snap);
        }

        for (i, snap) in snaps.iter_mut().enumerate() {
            if i == server || snap.infer_worker || snap.infer_up {
                continue;
            }
            let Some(state) = self.states.get_mut(i) else {
                continue;
            };
            if state.cfg.normalized_vllm_role() != VLLM_ROLE_AUTO {
                continue;
            }

            let refused_endpoint = snap.infer_on
                && snap
                    .infer_err
                    .to_ascii_lowercase()
                    .contains("connection refused");
            let unconfigured_peer = !snap.infer_on && server_snap.req_running > 0.0;
            if !state.infer_worker_detected && !refused_endpoint && !unconfigured_peer {
                continue;
            }
            if !state.infer_worker_detected && !has_busy_gpu(&snap.gpus) {
                continue;
            }
            state.infer_worker_detected = true;
            snap.infer_on = true;
            snap.infer_worker = true;
            attach_infer_peer(snap, &server_snap);
        }
    }
}

fn collect_one(st: &mut NodeState, timeout: Duration) -> Snapshot {
    let mut s = Snapshot {
        name: st.cfg.display().to_string(),
        when: SystemTime::now(),
        ..Snapshot::default()
    };

    match scrape_url(&st.cfg.node_url(), timeout) {
        Err(err) => {
            s.err = err;
        }
        Ok(hf) => {
            s.up = true;
            let now = Instant::now();
            fill_host(&mut s, &hf);

            let cpu_total = hf.sum("node_cpu_seconds_total");
            let cpu_idle = hf.sum_where("node_cpu_seconds_total", |l| {
                l.get("mode").map(String::as_str) == Some("idle")
            });
            let (core_total, core_idle) = per_core_cpu(&hf);
            let net_rx = hf.sum_where("node_network_receive_bytes_total", is_physical_iface);
            let net_tx = hf.sum_where("node_network_transmit_bytes_total", is_physical_iface);
            let disk_r = hf.sum_where("node_disk_read_bytes_total", is_physical_disk);
            let disk_w = hf.sum_where("node_disk_written_bytes_total", is_physical_disk);

            if st.have_prev {
                let dt = now.duration_since(st.prev_time).as_secs_f64();
                if dt > 0.0 {
                    let d_total = cpu_total - st.cpu_total;
                    if d_total > 0.0 {
                        s.cpu_pct = clampf(
                            100.0 * (1.0 - (cpu_idle - st.cpu_idle) / d_total),
                            0.0,
                            100.0,
                        );
                    }
                    s.per_core_util =
                        per_core_util(&core_total, &core_idle, &st.core_total, &st.core_idle);
                    s.net_rx_bps = nonneg(net_rx - st.net_rx) / dt;
                    s.net_tx_bps = nonneg(net_tx - st.net_tx) / dt;
                    s.disk_r_bps = nonneg(disk_r - st.disk_r) / dt;
                    s.disk_w_bps = nonneg(disk_w - st.disk_w) / dt;
                }
            }
            st.have_prev = true;
            st.prev_time = now;
            st.cpu_total = cpu_total;
            st.cpu_idle = cpu_idle;
            st.core_total = core_total;
            st.core_idle = core_idle;
            st.net_rx = net_rx;
            st.net_tx = net_tx;
            st.disk_r = disk_r;
            st.disk_w = disk_w;
        }
    }

    match scrape_url(&st.cfg.gpu_url(), timeout) {
        Err(err) => {
            s.gpu_err = err;
        }
        Ok(gf) => {
            s.gpu_up = true;
            s.gpus = parse_gpus(&gf);
        }
    }

    if st.cfg.normalized_vllm_role() == VLLM_ROLE_WORKER {
        s.infer_on = true;
        s.infer_worker = true;
    } else {
        let url = st.cfg.vllm_url();
        if !url.is_empty() {
            s.infer_on = true;
            match scrape_url(&url, timeout) {
                Err(err) => {
                    s.infer_err = err;
                }
                Ok(vf) => {
                    s.infer_up = true;
                    fill_infer(&mut s, &vf, st, Instant::now());
                }
            }
        }
    }

    s
}

pub fn attach_infer_peer(worker: &mut Snapshot, server: &Snapshot) {
    worker.infer_peer.clone_from(&server.name);
    worker.infer_model.clone_from(&server.infer_model);
}

pub fn has_busy_gpu(gpus: &[GPU]) -> bool {
    gpus.iter().any(|gpu| gpu.util_pct >= INFER_WORKER_BUSY_PCT)
}

/// Reads vLLM's Prometheus metrics and turns token/latency counters into rates/windowed averages.
pub fn fill_infer(s: &mut Snapshot, f: &Family, st: &mut NodeState, now: Instant) {
    s.req_running = f.sum("vllm:num_requests_running");
    s.req_waiting = f.sum("vllm:num_requests_waiting");
    // vLLM renamed the KV-cache gauge; accept both spellings.
    if let Some(v) = f.first("vllm:gpu_cache_usage_perc") {
        s.kv_cache_pct = clampf(v * 100.0, 0.0, 100.0);
    } else if let Some(v) = f.first("vllm:kv_cache_usage_perc") {
        s.kv_cache_pct = clampf(v * 100.0, 0.0, 100.0);
    }
    s.infer_model = vllm_model(f);

    let gen_tok = f.sum("vllm:generation_tokens_total");
    let prompt = f.sum("vllm:prompt_tokens_total");
    let ttft_sum = f.sum("vllm:time_to_first_token_seconds_sum");
    let ttft_count = f.sum("vllm:time_to_first_token_seconds_count");
    let mut itl_sum = f.sum("vllm:time_per_output_token_seconds_sum");
    let mut itl_count = f.sum("vllm:time_per_output_token_seconds_count");
    if itl_count == 0.0 {
        itl_sum = f.sum("vllm:inter_token_latency_seconds_sum");
        itl_count = f.sum("vllm:inter_token_latency_seconds_count");
    }
    let preempt = f.sum("vllm:num_preemptions_total");

    if st.vllm_have_prev {
        let dt = now.duration_since(st.vllm_prev_time).as_secs_f64();
        if dt > 0.0 {
            s.gen_tok_per_sec = nonneg(gen_tok - st.prev_gen_tok) / dt;
            s.prompt_tok_per_sec = nonneg(prompt - st.prev_prompt_tok) / dt;
        }
        let dc_ttft = ttft_count - st.prev_ttft_count;
        if dc_ttft > 0.0 {
            s.ttft_ms = nonneg(ttft_sum - st.prev_ttft_sum) / dc_ttft * 1000.0;
        }
        let dc_itl = itl_count - st.prev_itl_count;
        if dc_itl > 0.0 {
            s.itl_ms = nonneg(itl_sum - st.prev_itl_sum) / dc_itl * 1000.0;
        }
        s.preemptions = nonneg(preempt - st.prev_preempt);
    }
    st.vllm_have_prev = true;
    st.vllm_prev_time = now;
    st.prev_gen_tok = gen_tok;
    st.prev_prompt_tok = prompt;
    st.prev_ttft_sum = ttft_sum;
    st.prev_ttft_count = ttft_count;
    st.prev_itl_sum = itl_sum;
    st.prev_itl_count = itl_count;
    st.prev_preempt = preempt;
}

/// Pulls the served model name from the `"model_name"` label that vLLM attaches to its metrics.
pub fn vllm_model(f: &Family) -> String {
    for name in [
        "vllm:num_requests_running",
        "vllm:generation_tokens_total",
        "vllm:num_requests_waiting",
    ] {
        for sm in f.samples(name) {
            if let Some(m) = sm.labels.get("model_name")
                && !m.is_empty()
            {
                return m.clone();
            }
        }
    }
    String::new()
}

/// Walks `node_cpu_seconds_total` samples once, grouping by the `"cpu"` label.
/// Returns `(total_seconds, idle_seconds)` per core.
pub fn per_core_cpu(f: &Family) -> (HashMap<String, f64>, HashMap<String, f64>) {
    let mut total = HashMap::new();
    let mut idle = HashMap::new();
    for sm in f.samples("node_cpu_seconds_total") {
        let cpu = sm.labels.get("cpu").cloned().unwrap_or_default();
        *total.entry(cpu.clone()).or_insert(0.0) += sm.value;
        if sm.labels.get("mode").map(String::as_str) == Some("idle") {
            idle.insert(cpu, sm.value);
        }
    }
    (total, idle)
}

/// Computes per-core utilization (`%`) from current and previous counters,
/// ordered numerically by the `"cpu"` label.
pub fn per_core_util(
    total: &HashMap<String, f64>,
    idle: &HashMap<String, f64>,
    prev_total: &HashMap<String, f64>,
    prev_idle: &HashMap<String, f64>,
) -> Vec<f64> {
    if prev_total.is_empty() {
        return Vec::new();
    }
    let mut keys: Vec<&String> = total.keys().collect();
    keys.sort_by(|a, b| less_index_cmp(a, b));

    let mut out = Vec::with_capacity(keys.len());
    for k in keys {
        let cur_t = total.get(k).copied().unwrap_or(0.0);
        let prv_t = prev_total.get(k).copied().unwrap_or(0.0);
        let dt = cur_t - prv_t;
        if dt <= 0.0 {
            out.push(0.0);
            continue;
        }
        let cur_i = idle.get(k).copied().unwrap_or(0.0);
        let prv_i = prev_idle.get(k).copied().unwrap_or(0.0);
        let di = cur_i - prv_i;
        out.push(clampf(100.0 * (1.0 - di / dt), 0.0, 100.0));
    }
    out
}

/// Populates host metrics (`ncpu`, `load1`, `mem_*`, `uptime`, `root_fs_pct`) from `node_exporter`.
pub fn fill_host(s: &mut Snapshot, f: &Family) {
    let mut cpus = HashSet::new();
    for sm in f.samples("node_cpu_seconds_total") {
        let cpu = sm.labels.get("cpu").map_or("", String::as_str);
        cpus.insert(cpu);
    }
    s.ncpu = cpus.len();

    s.load1 = f.first("node_load1").unwrap_or(0.0);

    let mem_total = f.first("node_memory_MemTotal_bytes").unwrap_or(0.0);
    let mem_avail = f.first("node_memory_MemAvailable_bytes").unwrap_or(0.0);
    s.mem_total_b = mem_total;
    if mem_total > 0.0 {
        s.mem_used_b = mem_total - mem_avail;
        s.mem_used_pct = clampf(100.0 * s.mem_used_b / mem_total, 0.0, 100.0);
    }

    if let (Some(bt), Some(nt)) = (
        f.first("node_boot_time_seconds"),
        f.first("node_time_seconds"),
    ) && nt > bt
    {
        s.uptime = Duration::from_secs_f64(nt - bt);
    }

    let mut root_size = 0.0;
    let mut root_avail = 0.0;
    for sm in f.samples("node_filesystem_size_bytes") {
        if sm.labels.get("mountpoint").map(String::as_str) == Some("/") {
            root_size = sm.value;
        }
    }
    for sm in f.samples("node_filesystem_avail_bytes") {
        if sm.labels.get("mountpoint").map(String::as_str) == Some("/") {
            root_avail = sm.value;
        }
    }
    if root_size > 0.0 {
        s.root_fs_pct = clampf(100.0 * (1.0 - root_avail / root_size), 0.0, 100.0);
    }
}

/// Parses DCGM GPU metrics from a `Family`, ordered by numeric GPU index.
pub fn parse_gpus(f: &Family) -> Vec<GPU> {
    let mut by_idx: HashMap<String, GPU> = HashMap::new();
    let get_gpu = |by_idx: &mut HashMap<String, GPU>, labels: &HashMap<String, String>| {
        let id = labels.get("gpu").cloned().unwrap_or_default();
        let entry = by_idx.entry(id.clone()).or_insert_with(|| GPU {
            index: id,
            ..GPU::default()
        });
        if entry.model.is_empty()
            && let Some(m) = labels.get("modelName")
            && !m.is_empty()
        {
            entry.model.clone_from(m);
        }
    };

    for sm in f.samples("DCGM_FI_DEV_GPU_UTIL") {
        get_gpu(&mut by_idx, &sm.labels);
        if let Some(g) = by_idx.get_mut(sm.labels.get("gpu").map_or("", String::as_str)) {
            g.util_pct = sm.value;
        }
    }
    for sm in f.samples("DCGM_FI_DEV_FB_USED") {
        get_gpu(&mut by_idx, &sm.labels);
        if let Some(g) = by_idx.get_mut(sm.labels.get("gpu").map_or("", String::as_str)) {
            g.mem_used_b = sm.value * 1024.0 * 1024.0;
        }
    }
    for sm in f.samples("DCGM_FI_DEV_FB_TOTAL") {
        get_gpu(&mut by_idx, &sm.labels);
        if let Some(g) = by_idx.get_mut(sm.labels.get("gpu").map_or("", String::as_str)) {
            g.mem_total_b = sm.value * 1024.0 * 1024.0;
        }
    }
    for sm in f.samples("DCGM_FI_DEV_GPU_TEMP") {
        get_gpu(&mut by_idx, &sm.labels);
        if let Some(g) = by_idx.get_mut(sm.labels.get("gpu").map_or("", String::as_str)) {
            g.temp_c = sm.value;
        }
    }
    for sm in f.samples("DCGM_FI_DEV_POWER_USAGE") {
        get_gpu(&mut by_idx, &sm.labels);
        if let Some(g) = by_idx.get_mut(sm.labels.get("gpu").map_or("", String::as_str)) {
            g.power_w = sm.value;
        }
    }
    for sm in f.samples("DCGM_FI_DEV_SM_CLOCK") {
        get_gpu(&mut by_idx, &sm.labels);
        if let Some(g) = by_idx.get_mut(sm.labels.get("gpu").map_or("", String::as_str)) {
            g.sm_clock_mhz = sm.value;
        }
    }

    let mut free: HashMap<String, f64> = HashMap::new();
    for sm in f.samples("DCGM_FI_DEV_FB_FREE") {
        let id = sm.labels.get("gpu").cloned().unwrap_or_default();
        *free.entry(id).or_insert(0.0) += sm.value * 1024.0 * 1024.0;
    }
    for (id, g) in &mut by_idx {
        if g.mem_total_b == 0.0 {
            g.mem_total_b = g.mem_used_b + free.get(id).copied().unwrap_or(0.0);
        }
    }

    let mut out: Vec<GPU> = by_idx.into_values().collect();
    out.sort_by(|a, b| less_index_cmp(&a.index, &b.index));
    out
}

/// Orders GPU/CPU index labels numerically when possible (`"2" < "10"`).
pub fn less_index(a: &str, b: &str) -> bool {
    if a.len() != b.len() {
        return a.len() < b.len();
    }
    a < b
}

fn less_index_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    a.len().cmp(&b.len()).then_with(|| a.cmp(b))
}

/// Returns `true` if `labels["device"]` is a physical network interface.
pub fn is_physical_iface(labels: &HashMap<String, String>) -> bool {
    let d = labels.get("device").map_or("", String::as_str);
    if d.is_empty() || d == "lo" {
        return false;
    }
    for prefix in [
        "docker", "veth", "br-", "virbr", "cni", "flannel", "tap", "tun", "kube",
    ] {
        if d.starts_with(prefix) {
            return false;
        }
    }
    true
}

/// Returns `true` if `labels["device"]` is a physical block disk.
pub fn is_physical_disk(labels: &HashMap<String, String>) -> bool {
    let d = labels.get("device").map_or("", String::as_str);
    if d.is_empty() {
        return false;
    }
    for prefix in ["loop", "ram", "dm-", "sr", "fd", "md"] {
        if d.starts_with(prefix) {
            return false;
        }
    }
    true
}

pub const fn clampf(v: f64, lo: f64, hi: f64) -> f64 {
    if v < lo {
        lo
    } else if v > hi {
        hi
    } else {
        v
    }
}

pub const fn nonneg(v: f64) -> f64 {
    if v < 0.0 { 0.0 } else { v }
}

/// Scrapes a Prometheus HTTP endpoint and parses its text body.
pub fn scrape_url(url: &str, timeout: Duration) -> Result<Family, String> {
    let (status_code, status_line, body) = http_get_bytes(url, timeout, 4 << 20)?;
    if status_code != 200 {
        return Err(format!("HTTP {status_line}"));
    }
    parse_text(Cursor::new(body)).map_err(|e| e.to_string())
}

/// Performs an HTTP/1.1 `GET` request over `TcpStream` with `timeout` and returns
/// `(status_code, status_text, body_bytes)`.
pub fn http_get_bytes(
    url: &str,
    timeout: Duration,
    max_bytes: usize,
) -> Result<(u16, String, Vec<u8>), String> {
    let without_scheme = url
        .strip_prefix("http://")
        .ok_or_else(|| format!("unsupported URL scheme in {url}"))?;
    let (host_port, path) = match without_scheme.find('/') {
        Some(idx) => (&without_scheme[..idx], &without_scheme[idx..]),
        None => (without_scheme, "/"),
    };
    let connect_target = if host_port.contains(':') {
        host_port.to_string()
    } else {
        format!("{host_port}:80")
    };

    let mut addrs = connect_target
        .to_socket_addrs()
        .map_err(|e| format_io_err(&connect_target, &e))?;
    let addr = addrs
        .next()
        .ok_or_else(|| format!("dial tcp {connect_target}: no addresses resolved"))?;

    let mut stream = TcpStream::connect_timeout(&addr, timeout)
        .map_err(|e| format_io_err(&connect_target, &e))?;
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));

    let req = format!(
        "GET {path} HTTP/1.1\r\nHost: {host_port}\r\nUser-Agent: sparktop/0.1\r\nAccept: */*\r\nConnection: close\r\n\r\n"
    );
    stream
        .write_all(req.as_bytes())
        .map_err(|e| format_io_err(&connect_target, &e))?;

    let mut reader = BufReader::new(stream);
    let mut status_line = String::new();
    reader
        .read_line(&mut status_line)
        .map_err(|e| format_io_err(&connect_target, &e))?;
    let status_trimmed = status_line.trim();
    if status_trimmed.is_empty() {
        return Err("EOF".to_string());
    }
    // Parse "HTTP/1.1 200 OK"
    let mut parts = status_trimmed.splitn(2, ' ');
    let _http_ver = parts.next().unwrap_or("");
    let status_rest = parts.next().unwrap_or("").trim().to_string();
    let code_str = status_rest.split_whitespace().next().unwrap_or("");
    let status_code: u16 = code_str
        .parse()
        .map_err(|_| format!("malformed HTTP status: {status_trimmed}"))?;

    let mut chunked = false;
    let mut content_length: Option<usize> = None;
    loop {
        let mut hdr = String::new();
        let n = reader
            .read_line(&mut hdr)
            .map_err(|e| format_io_err(&connect_target, &e))?;
        if n == 0 || hdr == "\r\n" || hdr == "\n" {
            break;
        }
        if let Some((k, v)) = hdr.split_once(':') {
            let k_lower = k.trim().to_ascii_lowercase();
            let v_trim = v.trim().to_ascii_lowercase();
            if k_lower == "transfer-encoding" && v_trim.contains("chunked") {
                chunked = true;
            } else if k_lower == "content-length"
                && let Ok(len) = v_trim.parse::<usize>()
            {
                content_length = Some(len);
            }
        }
    }

    let mut body = Vec::new();
    if chunked {
        loop {
            let mut size_line = String::new();
            let n = reader
                .read_line(&mut size_line)
                .map_err(|e| format_io_err(&connect_target, &e))?;
            if n == 0 {
                break;
            }
            let size_hex = size_line.trim().split(';').next().unwrap_or("").trim();
            if size_hex.is_empty() {
                continue;
            }
            let chunk_size = usize::from_str_radix(size_hex, 16)
                .map_err(|_| format!("invalid chunk size {size_hex:?}"))?;
            if chunk_size == 0 {
                break;
            }
            let to_read = chunk_size.min(max_bytes.saturating_sub(body.len()));
            let mut chunk_buf = vec![0u8; to_read];
            reader
                .read_exact(&mut chunk_buf)
                .map_err(|e| format_io_err(&connect_target, &e))?;
            body.extend_from_slice(&chunk_buf);
            if chunk_size > to_read {
                break;
            }
            let mut crlf = [0u8; 2];
            let _ = reader.read_exact(&mut crlf);
        }
    } else if let Some(len) = content_length {
        let limit = len.min(max_bytes);
        body.resize(limit, 0);
        reader
            .read_exact(&mut body)
            .map_err(|e| format_io_err(&connect_target, &e))?;
    } else {
        reader
            .take(max_bytes as u64)
            .read_to_end(&mut body)
            .map_err(|e| format_io_err(&connect_target, &e))?;
    }

    Ok((status_code, status_rest, body))
}

fn format_io_err(target: &str, err: &io::Error) -> String {
    if err.kind() == io::ErrorKind::ConnectionRefused {
        format!("dial tcp {target}: connect: connection refused")
    } else if err.kind() == io::ErrorKind::TimedOut || err.kind() == io::ErrorKind::WouldBlock {
        format!("dial tcp {target}: context deadline exceeded")
    } else {
        format!("dial tcp {target}: {err}")
    }
}
