//! Metrics scraping, Prometheus text parsing, and per-node snapshot calculation.

pub mod collect;
pub mod mock;
pub mod model;
pub mod parse;

pub use collect::{
    Collector, INFER_WORKER_BUSY_PCT, NodeState, attach_infer_peer, clampf, fill_host, fill_infer,
    has_busy_gpu, http_get_bytes, is_physical_disk, is_physical_iface, less_index, nonneg,
    parse_gpus, per_core_cpu, per_core_util, scrape_url, vllm_model,
};
pub use mock::MockGenerator;
pub use model::{GPU, Snapshot};
pub use parse::{Family, Sample, is_finite, parse_labels, parse_line, parse_str, parse_text};

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::float_cmp)]
mod tests {
    use super::*;
    use crate::config::{Node, VLLM_ROLE_SERVER, VLLM_ROLE_WORKER};
    use std::collections::HashMap;
    use std::io::Cursor;

    const SAMPLE_EXPOSITION: &str = "\
# HELP node_cpu_seconds_total Seconds the CPUs spent in each mode.
# TYPE node_cpu_seconds_total counter
node_cpu_seconds_total{cpu=\"0\",mode=\"idle\"} 1234.5
node_cpu_seconds_total{cpu=\"0\",mode=\"user\"} 10
node_cpu_seconds_total{cpu=\"1\",mode=\"idle\"} 2000
node_load1 0.42
node_memory_MemTotal_bytes 1.34217728e+11
node_memory_MemAvailable_bytes 1e+11
node_filesystem_avail_bytes{device=\"/dev/nvme0n1p2\",fstype=\"ext4\",mountpoint=\"/\"} 5e+09
node_filesystem_size_bytes{device=\"/dev/nvme0n1p2\",fstype=\"ext4\",mountpoint=\"/\"} 1e+10
node_network_receive_bytes_total{device=\"eth0\"} 1000
node_network_receive_bytes_total{device=\"docker0\"} 999999
DCGM_FI_DEV_GPU_UTIL{gpu=\"0\",UUID=\"GPU-abc\",modelName=\"NVIDIA GB10\",Hostname=\"spark-01\"} 42
DCGM_FI_DEV_FB_USED{gpu=\"0\",modelName=\"NVIDIA GB10\"} 18000
DCGM_FI_DEV_FB_FREE{gpu=\"0\",modelName=\"NVIDIA GB10\"} 100000
DCGM_FI_DEV_GPU_TEMP{gpu=\"0\",modelName=\"NVIDIA GB10\"} 61
";

    #[test]
    fn test_parse_text() {
        let f = parse_text(Cursor::new(SAMPLE_EXPOSITION.as_bytes())).unwrap();

        let want = 1234.5 + 10.0 + 2000.0;
        assert_eq!(f.sum("node_cpu_seconds_total"), want);

        let idle = f.sum_where("node_cpu_seconds_total", |l| {
            l.get("mode").map(String::as_str) == Some("idle")
        });
        assert_eq!(idle, 3234.5);

        assert_eq!(f.first("node_load1"), Some(0.42));

        // only eth0 should count as a physical interface
        let rx = f.sum_where("node_network_receive_bytes_total", is_physical_iface);
        assert_eq!(rx, 1000.0);
    }

    #[test]
    fn test_parse_gpus() {
        let f = parse_str(SAMPLE_EXPOSITION).unwrap();
        let gpus = parse_gpus(&f);
        assert_eq!(gpus.len(), 1);
        let g = &gpus[0];
        assert_eq!(g.index, "0");
        assert_eq!(g.model, "NVIDIA GB10");
        assert_eq!(g.util_pct, 42.0);
        assert_eq!(g.temp_c, 61.0);
        assert_eq!(g.mem_used_b, 18000.0 * 1024.0 * 1024.0);
        assert_eq!(g.mem_total_b, (18000.0 + 100_000.0) * 1024.0 * 1024.0);
    }

    #[test]
    fn test_physical_filters() {
        for d in ["eth0", "enp4s0", "wlan0", "ib0"] {
            let mut m = HashMap::new();
            m.insert("device".to_string(), d.to_string());
            assert!(is_physical_iface(&m), "{d} should be physical");
        }
        for d in ["lo", "docker0", "veth123", "br-abc", "virbr0"] {
            let mut m = HashMap::new();
            m.insert("device".to_string(), d.to_string());
            assert!(!is_physical_iface(&m), "{d} should be excluded");
        }

        let mut nvme = HashMap::new();
        nvme.insert("device".to_string(), "nvme0n1".to_string());
        let mut loop0 = HashMap::new();
        loop0.insert("device".to_string(), "loop0".to_string());
        assert!(is_physical_disk(&nvme));
        assert!(!is_physical_disk(&loop0));
    }

    #[test]
    fn test_reconcile_inference_detects_cluster_worker() {
        let mut c = Collector::new(
            vec![
                Node {
                    name: "server".to_string(),
                    vllm_port: 8000,
                    ..Node::default()
                },
                Node {
                    name: "worker".to_string(),
                    vllm_port: 8000,
                    ..Node::default()
                },
            ],
            std::time::Duration::from_secs(3),
        );
        let mut snaps = vec![
            Snapshot {
                name: "server".to_string(),
                infer_on: true,
                infer_up: true,
                infer_model: "model-a".to_string(),
                ..Snapshot::default()
            },
            Snapshot {
                name: "worker".to_string(),
                infer_on: true,
                infer_err: "dial tcp 10.0.0.2:8000: connect: connection refused".to_string(),
                gpus: vec![GPU {
                    util_pct: 95.0,
                    ..GPU::default()
                }],
                ..Snapshot::default()
            },
        ];

        c.reconcile_inference(&mut snaps);

        assert!(
            snaps[1].infer_worker,
            "busy connection-refused peer was not recognized as a worker"
        );
        assert_eq!(snaps[1].infer_peer, "server");
        assert_eq!(snaps[1].infer_model, "model-a");

        // Once positively identified, the worker remains labeled during idle
        // samples as long as its endpoint still refuses connections.
        snaps[1] = Snapshot {
            name: "worker".to_string(),
            infer_on: true,
            infer_err: "connection refused".to_string(),
            gpus: vec![GPU {
                util_pct: 0.0,
                ..GPU::default()
            }],
            ..Snapshot::default()
        };
        c.reconcile_inference(&mut snaps);
        assert!(
            snaps[1].infer_worker,
            "detected worker flickered back to a failed endpoint while idle"
        );
    }

    #[test]
    fn test_reconcile_inference_leaves_idle_auto_node_failed() {
        let mut c = Collector::new(
            vec![
                Node {
                    name: "server".to_string(),
                    vllm_port: 8000,
                    ..Node::default()
                },
                Node {
                    name: "peer".to_string(),
                    vllm_port: 8000,
                    ..Node::default()
                },
            ],
            std::time::Duration::from_secs(3),
        );
        let mut snaps = vec![
            Snapshot {
                name: "server".to_string(),
                infer_on: true,
                infer_up: true,
                ..Snapshot::default()
            },
            Snapshot {
                name: "peer".to_string(),
                infer_on: true,
                infer_err: "connection refused".to_string(),
                gpus: vec![GPU {
                    util_pct: 0.0,
                    ..GPU::default()
                }],
                ..Snapshot::default()
            },
        ];

        c.reconcile_inference(&mut snaps);
        assert!(
            !snaps[1].infer_worker,
            "idle auto node was incorrectly classified as a worker"
        );
    }

    #[test]
    fn test_reconcile_inference_detects_unconfigured_busy_peer() {
        let mut c = Collector::new(
            vec![
                Node {
                    name: "server".to_string(),
                    vllm_port: 8000,
                    ..Node::default()
                },
                Node {
                    name: "worker".to_string(),
                    ..Node::default()
                },
            ],
            std::time::Duration::from_secs(3),
        );
        let mut snaps = vec![
            Snapshot {
                name: "server".to_string(),
                infer_on: true,
                infer_up: true,
                infer_model: "model-a".to_string(),
                req_running: 2.0,
                ..Snapshot::default()
            },
            Snapshot {
                name: "worker".to_string(),
                gpus: vec![GPU {
                    util_pct: 96.0,
                    ..GPU::default()
                }],
                ..Snapshot::default()
            },
        ];

        c.reconcile_inference(&mut snaps);
        assert!(snaps[1].infer_on);
        assert!(snaps[1].infer_worker);
        assert_eq!(snaps[1].infer_peer, "server");
    }

    #[test]
    fn test_reconcile_inference_attaches_explicit_idle_worker() {
        let mut c = Collector::new(
            vec![
                Node {
                    name: "server".to_string(),
                    vllm_port: 8000,
                    vllm_role: VLLM_ROLE_SERVER.to_string(),
                    ..Node::default()
                },
                Node {
                    name: "worker".to_string(),
                    vllm_role: VLLM_ROLE_WORKER.to_string(),
                    ..Node::default()
                },
            ],
            std::time::Duration::from_secs(3),
        );
        let mut snaps = vec![
            Snapshot {
                name: "server".to_string(),
                infer_on: true,
                infer_up: true,
                infer_model: "model-a".to_string(),
                ..Snapshot::default()
            },
            Snapshot {
                name: "worker".to_string(),
                infer_on: true,
                infer_worker: true,
                ..Snapshot::default()
            },
        ];

        c.reconcile_inference(&mut snaps);
        assert_eq!(snaps[1].infer_peer, "server");
        assert_eq!(snaps[1].infer_model, "model-a");
    }

    #[test]
    fn test_http_collector_and_vllm_deltas() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::thread;
        use std::time::Duration;

        let node_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let node_port = node_listener.local_addr().unwrap().port();
        let gpu_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let gpu_port = gpu_listener.local_addr().unwrap().port();
        let vllm_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let vllm_port = vllm_listener.local_addr().unwrap().port();

        let step = Arc::new(AtomicUsize::new(0));
        let step_node = Arc::clone(&step);
        thread::spawn(move || {
            for stream in node_listener.incoming().take(2).flatten() {
                let mut s = stream;
                let mut req = [0u8; 512];
                let _ = s.read(&mut req);
                let idx = step_node.load(Ordering::SeqCst);
                let body = if idx == 0 {
                    "node_cpu_seconds_total{cpu=\"0\",mode=\"idle\"} 100\n\
                     node_cpu_seconds_total{cpu=\"0\",mode=\"user\"} 100\n\
                     node_load1 1.5\n\
                     node_memory_MemTotal_bytes 1000\n\
                     node_memory_MemAvailable_bytes 250\n\
                     node_boot_time_seconds 1000\n\
                     node_time_seconds 2000\n\
                     node_network_receive_bytes_total{device=\"eth0\"} 1000\n\
                     node_network_transmit_bytes_total{device=\"eth0\"} 500\n\
                     node_disk_read_bytes_total{device=\"nvme0n1\"} 2000\n\
                     node_disk_written_bytes_total{device=\"nvme0n1\"} 1000\n"
                } else {
                    "node_cpu_seconds_total{cpu=\"0\",mode=\"idle\"} 105\n\
                     node_cpu_seconds_total{cpu=\"0\",mode=\"user\"} 115\n\
                     node_load1 2.0\n\
                     node_memory_MemTotal_bytes 1000\n\
                     node_memory_MemAvailable_bytes 200\n\
                     node_boot_time_seconds 1000\n\
                     node_time_seconds 2001\n\
                     node_network_receive_bytes_total{device=\"eth0\"} 3000\n\
                     node_network_transmit_bytes_total{device=\"eth0\"} 1500\n\
                     node_disk_read_bytes_total{device=\"nvme0n1\"} 4000\n\
                     node_disk_written_bytes_total{device=\"nvme0n1\"} 2000\n"
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = s.write_all(resp.as_bytes());
            }
        });

        thread::spawn(move || {
            for stream in gpu_listener.incoming().take(2).flatten() {
                let mut s = stream;
                let mut req = [0u8; 512];
                let _ = s.read(&mut req);
                let body = "DCGM_FI_DEV_GPU_UTIL{gpu=\"0\",modelName=\"NVIDIA GB10\"} 85\n\
                            DCGM_FI_DEV_GPU_TEMP{gpu=\"0\",modelName=\"NVIDIA GB10\"} 72\n\
                            DCGM_FI_DEV_POWER_USAGE{gpu=\"0\",modelName=\"NVIDIA GB10\"} 105\n\
                            DCGM_FI_DEV_SM_CLOCK{gpu=\"0\",modelName=\"NVIDIA GB10\"} 2400\n";
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = s.write_all(resp.as_bytes());
            }
        });

        let step_vllm = Arc::clone(&step);
        thread::spawn(move || {
            for stream in vllm_listener.incoming().take(2).flatten() {
                let mut s = stream;
                let mut req = [0u8; 512];
                let _ = s.read(&mut req);
                let idx = step_vllm.load(Ordering::SeqCst);
                let body = if idx == 0 {
                    "vllm:num_requests_running{model_name=\"llama-3\"} 3\n\
                     vllm:num_requests_waiting{model_name=\"llama-3\"} 1\n\
                     vllm:gpu_cache_usage_perc{model_name=\"llama-3\"} 0.55\n\
                     vllm:generation_tokens_total{model_name=\"llama-3\"} 100\n\
                     vllm:prompt_tokens_total{model_name=\"llama-3\"} 500\n\
                     vllm:time_to_first_token_seconds_sum{model_name=\"llama-3\"} 1.0\n\
                     vllm:time_to_first_token_seconds_count{model_name=\"llama-3\"} 2\n\
                     vllm:inter_token_latency_seconds_sum{model_name=\"llama-3\"} 0.2\n\
                     vllm:inter_token_latency_seconds_count{model_name=\"llama-3\"} 10\n\
                     vllm:num_preemptions_total{model_name=\"llama-3\"} 0\n"
                } else {
                    "vllm:num_requests_running{model_name=\"llama-3\"} 4\n\
                     vllm:num_requests_waiting{model_name=\"llama-3\"} 0\n\
                     vllm:gpu_cache_usage_perc{model_name=\"llama-3\"} 0.65\n\
                     vllm:generation_tokens_total{model_name=\"llama-3\"} 180\n\
                     vllm:prompt_tokens_total{model_name=\"llama-3\"} 900\n\
                     vllm:time_to_first_token_seconds_sum{model_name=\"llama-3\"} 1.5\n\
                     vllm:time_to_first_token_seconds_count{model_name=\"llama-3\"} 4\n\
                     vllm:inter_token_latency_seconds_sum{model_name=\"llama-3\"} 0.5\n\
                     vllm:inter_token_latency_seconds_count{model_name=\"llama-3\"} 25\n\
                     vllm:num_preemptions_total{model_name=\"llama-3\"} 2\n"
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = s.write_all(resp.as_bytes());
            }
        });

        let mut collector = Collector::new(
            vec![Node {
                name: "spark-test".to_string(),
                host: "127.0.0.1".to_string(),
                node_port,
                gpu_port,
                vllm_port,
                ..Node::default()
            }],
            Duration::from_secs(2),
        );

        let snaps1 = collector.collect();
        assert_eq!(snaps1.len(), 1);
        assert!(snaps1[0].up);
        assert!(snaps1[0].gpu_up);
        assert!(snaps1[0].infer_up);
        assert_eq!(snaps1[0].infer_model, "llama-3");
        assert!((snaps1[0].kv_cache_pct - 55.0).abs() < 1e-6);

        step.store(1, Ordering::SeqCst);
        thread::sleep(Duration::from_millis(20));
        let snaps2 = collector.collect();
        assert!(snaps2[0].cpu_pct > 70.0 && snaps2[0].cpu_pct < 80.0);
        assert!(snaps2[0].gen_tok_per_sec > 0.0);
        assert!(snaps2[0].prompt_tok_per_sec > 0.0);
        assert!((snaps2[0].ttft_ms - 250.0).abs() < 1e-5);
        assert!((snaps2[0].itl_ms - 20.0).abs() < 1e-5);
        assert_eq!(snaps2[0].preemptions, 2.0);
    }
}
