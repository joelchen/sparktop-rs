//! `sparktop health` subcommand: probes TCP and `/metrics` reachability on `:9100` and `:9400`.

use std::io::{self, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

use crate::config::parse_duration;
use crate::metrics::http_get_bytes;

fn print_usage() {
    eprint!(
        "usage: sparktop health <host[:port]> [<host[:port]> ...]\n  \
         bare host probes both :9100 (node) and :9400 (gpu)\n  \
         -timeout duration\n    \tper-check TCP / HTTP timeout (default 3s)\n"
    );
}

/// Probes `node_exporter` and `dcgm-exporter` reachability on each spec.
pub fn health(args: &[String]) -> i32 {
    let mut timeout = Duration::from_secs(3);
    let mut specs = Vec::new();
    let mut i = 0;
    let mut parsing_flags = true;

    while i < args.len() {
        let arg = &args[i];
        if parsing_flags && arg == "--" {
            parsing_flags = false;
            i += 1;
            continue;
        }
        if parsing_flags && (arg == "-h" || arg == "--help") {
            print_usage();
            return 2;
        }
        if parsing_flags && (arg == "-timeout" || arg == "--timeout") {
            let Some(val) = args.get(i + 1) else {
                eprintln!("flag needs an argument: {arg}");
                print_usage();
                return 2;
            };
            match parse_duration(val) {
                Ok(d) => timeout = d,
                Err(e) => {
                    eprintln!("invalid value {val:?} for flag {arg}: {e}");
                    print_usage();
                    return 2;
                }
            }
            i += 2;
            continue;
        }
        if parsing_flags
            && let Some(val) = arg
                .strip_prefix("-timeout=")
                .or_else(|| arg.strip_prefix("--timeout="))
        {
            match parse_duration(val) {
                Ok(d) => timeout = d,
                Err(e) => {
                    eprintln!("invalid value {val:?} for flag -timeout: {e}");
                    print_usage();
                    return 2;
                }
            }
            i += 1;
            continue;
        }
        if parsing_flags && arg.starts_with('-') {
            eprintln!("flag provided but not defined: {arg}");
            print_usage();
            return 2;
        }
        parsing_flags = false;
        specs.push(arg.clone());
        i += 1;
    }

    if specs.is_empty() {
        print_usage();
        return 2;
    }

    let mut bad = 0usize;
    for spec in &specs {
        let (host, ports) = parse_health_spec(spec);
        for port in ports {
            if !check_one(&host, port, timeout) {
                bad += 1;
            }
        }
        println!();
    }

    if bad > 0 {
        eprintln!("{bad} check(s) failed.");
        return 1;
    }
    println!("All checks passed.");
    0
}

/// Parses a health target spec (`"[user@]host[:port]"`).
/// Bare host returns `(host, vec![9100, 9400])`; `host:port` returns `(host, vec![port])`.
pub fn parse_health_spec(spec: &str) -> (String, Vec<u16>) {
    let stripped = match spec.find('@') {
        Some(idx) => &spec[idx + 1..],
        None => spec,
    };
    match stripped.split_once(':') {
        None => (stripped.to_string(), vec![9100, 9400]),
        Some((h, p)) => match p.parse::<u16>() {
            Ok(port) => (h.to_string(), vec![port]),
            Err(_) => (stripped.to_string(), vec![9100, 9400]),
        },
    }
}

/// Probes TCP connectivity and `/metrics` HTTP response on `(host, port)`.
pub fn check_one(host: &str, port: u16, timeout: Duration) -> bool {
    let addr = format!("{host}:{port}");
    let label = service_label(port);

    print!("[{addr} {label}] tcp ");
    let _ = io::stdout().flush();

    let resolved = addr.to_socket_addrs().and_then(|mut it| {
        it.next()
            .ok_or_else(|| io::Error::new(io::ErrorKind::AddrNotAvailable, "no address resolved"))
    });
    let sock_addr = match resolved {
        Ok(a) => a,
        Err(err) => {
            println!("FAIL — {err}");
            return false;
        }
    };

    if let Err(err) = TcpStream::connect_timeout(&sock_addr, timeout) {
        println!("FAIL — {err}");
        return false;
    }
    print!("ok  ");
    let _ = io::stdout().flush();

    let url = format!("http://{addr}/metrics");
    match http_get_bytes(&url, timeout, 256 * 1024) {
        Err(err) => {
            println!("/metrics FAIL — {err}");
            false
        }
        Ok((status_code, status_line, body)) => {
            if status_code != 200 {
                println!("/metrics FAIL — HTTP {status_line}");
                return false;
            }
            println!("/metrics ok — {}", summarize(&body, port));
            true
        }
    }
}

/// Returns `"node"` for port 9100, `"gpu"` for port 9400, or `""` otherwise.
pub const fn service_label(port: u16) -> &'static str {
    match port {
        9100 => "node",
        9400 => "gpu",
        _ => "",
    }
}

/// Inspects a `/metrics` body for expected DCGM or `node_exporter` metric names.
pub fn summarize(body: &[u8], port: u16) -> &'static str {
    let s = String::from_utf8_lossy(body);
    if port == 9400 {
        if s.contains("DCGM_FI_DEV_GPU_UTIL") {
            return "GPU metrics present";
        }
        return "no DCGM metrics found";
    }
    if s.contains("node_cpu_seconds_total") {
        return "node metrics present";
    }
    "responded"
}
