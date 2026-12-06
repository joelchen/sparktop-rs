//! Synthetic mock telemetry generator for `--mock` mode on NVIDIA DGX Spark (GB10) clusters.

use std::time::{Duration, SystemTime};

use crate::config::{Node, VLLM_ROLE_WORKER};
use crate::metrics::model::{GPU, Snapshot};

/// Generates deterministic, smoothly varying synthetic `Snapshot` telemetry for a DGX Spark cluster.
#[derive(Debug, Clone)]
pub struct MockGenerator {
    nodes: Vec<Node>,
    tick: u64,
}

impl MockGenerator {
    /// Creates a new `MockGenerator` for the provided nodes (or a default 2-node cluster if empty).
    pub fn new(nodes: Vec<Node>) -> Self {
        let nodes = if nodes.is_empty() {
            vec![
                Node {
                    name: "spark-01".to_string(),
                    host: "192.168.1.101".to_string(),
                    vllm_port: 8000,
                    vllm_role: "server".to_string(),
                    ..Node::default()
                },
                Node {
                    name: "spark-02".to_string(),
                    host: "192.168.1.102".to_string(),
                    vllm_port: 8000,
                    vllm_role: "worker".to_string(),
                    ..Node::default()
                },
            ]
        } else {
            nodes
        };
        Self { nodes, tick: 0 }
    }

    /// Returns the mock cluster nodes.
    pub fn nodes(&self) -> &[Node] {
        &self.nodes
    }

    /// Advances the simulation clock by one tick and returns synthetic snapshots for all nodes.
    pub fn next_snapshots(&mut self) -> Vec<Snapshot> {
        self.tick = self.tick.wrapping_add(1);
        let t = self.tick as f64;
        let phase = (t * 0.25).sin();
        let server_name = self
            .nodes
            .first()
            .map_or_else(|| "spark-01".to_string(), |n| n.display().to_string());

        self.nodes
            .iter()
            .enumerate()
            .map(|(idx, node)| {
                let is_worker = idx > 0 || node.normalized_vllm_role() == VLLM_ROLE_WORKER;
                let node_offset = (idx as f64) * 0.7;
                let wave = ((t * 0.2) + node_offset).sin();

                let util_pct = (78.0 + 16.0 * wave).clamp(5.0, 99.0);
                let temp_c = (68.0 + 9.0 * wave).clamp(45.0, 85.0);
                let power_w = (96.0 + 22.0 * wave).clamp(35.0, 138.0);
                let sm_clock_mhz = 2415.0 + 45.0 * wave;

                let mem_total_b = 128.0 * 1024.0 * 1024.0 * 1024.0;
                let mem_used_pct = if is_worker {
                    71.0 + 3.0 * wave
                } else {
                    74.0 + 4.0 * wave
                };
                let mem_used_b = mem_total_b * (mem_used_pct / 100.0);

                let per_core_util: Vec<f64> = (0..20)
                    .map(|c| {
                        let c_wave = ((t * 0.3) + (f64::from(c) * 0.4) + node_offset).sin();
                        (35.0 + 30.0 * c_wave).clamp(2.0, 95.0)
                    })
                    .collect();
                let cpu_pct =
                    per_core_util.iter().sum::<f64>() / (per_core_util.len().max(1) as f64);

                Snapshot {
                    name: node.display().to_string(),
                    when: SystemTime::now(),
                    up: true,
                    gpu_up: true,
                    err: String::new(),
                    gpu_err: String::new(),
                    ncpu: 20,
                    cpu_pct,
                    per_core_util,
                    load1: 4.2 + 1.5 * wave,
                    mem_total_b,
                    mem_used_b,
                    mem_used_pct,
                    root_fs_pct: 42.0 + (idx as f64 * 5.0),
                    uptime: Duration::from_secs(14 * 86400 + 6 * 3600 + self.tick),
                    net_rx_bps: (48.0 + 18.0 * wave).max(1.0) * 1024.0 * 1024.0,
                    net_tx_bps: (44.0 + 16.0 * phase).max(1.0) * 1024.0 * 1024.0,
                    disk_r_bps: (12.0 + 8.0 * wave).max(0.5) * 1024.0 * 1024.0,
                    disk_w_bps: (4.0 + 2.5 * phase).max(0.2) * 1024.0 * 1024.0,
                    gpus: vec![GPU {
                        index: "0".to_string(),
                        model: "NVIDIA GB10".to_string(),
                        util_pct,
                        mem_used_b,
                        mem_total_b,
                        temp_c,
                        power_w,
                        sm_clock_mhz,
                    }],
                    infer_on: true,
                    infer_up: !is_worker,
                    infer_err: String::new(),
                    infer_worker: is_worker,
                    infer_peer: if is_worker {
                        server_name.clone()
                    } else {
                        String::new()
                    },
                    infer_model: "Qwen2.5-72B-Instruct-AWQ".to_string(),
                    req_running: if is_worker {
                        0.0
                    } else {
                        (4.0 + 2.0 * phase).round().max(1.0)
                    },
                    req_waiting: if is_worker {
                        0.0
                    } else if phase > 0.7 {
                        1.0
                    } else {
                        0.0
                    },
                    kv_cache_pct: if is_worker {
                        0.0
                    } else {
                        (62.0 + 14.0 * phase).clamp(10.0, 94.0)
                    },
                    gen_tok_per_sec: if is_worker {
                        0.0
                    } else {
                        (84.0 + 22.0 * phase).max(12.0)
                    },
                    prompt_tok_per_sec: if is_worker {
                        0.0
                    } else {
                        (620.0 + 180.0 * wave).max(50.0)
                    },
                    ttft_ms: if is_worker {
                        0.0
                    } else {
                        (185.0 + 45.0 * wave).max(40.0)
                    },
                    itl_ms: if is_worker {
                        0.0
                    } else {
                        (14.5 + 3.5 * wave).max(5.0)
                    },
                    preemptions: 0.0,
                }
            })
            .collect()
    }
}
