//! Command-line subcommand router for `sparktop`.

pub mod dashboard;
pub mod deploy;
pub mod health;
pub mod ssh;
pub mod teardown;
pub mod version;

use std::io::{self, Write};

pub use dashboard::{DashboardFlags, dashboard, parse_dashboard_flags, resolve_dashboard_config};
pub use deploy::deploy;
pub use health::{check_one, health, parse_health_spec, service_label, summarize};
pub use ssh::{REMOTE_DIR, ssh_cmd, ssh_pipe, ssh_run};
pub use teardown::teardown;
pub use version::{BUILD_DATE, COMMIT, VERSION, format_version, version};

/// Routes `args` (`std::env::args().skip(1)`) to a subcommand and returns the exit code.
/// Bare `sparktop` and `sparktop -flag …` run the dashboard.
pub fn dispatch(args: &[String]) -> i32 {
    if args.is_empty() {
        return dashboard(&[]);
    }
    let first = &args[0];
    if first == "help" || first == "-h" || first == "--help" {
        let _ = print_usage(&mut io::stdout());
        return 0;
    }
    if first.is_empty() || first.starts_with('-') {
        return dashboard(args);
    }
    let rest = &args[1..];
    match first.as_str() {
        "dashboard" => dashboard(rest),
        "deploy" => deploy(rest),
        "teardown" => teardown(rest),
        "health" => health(rest),
        "ssh" => ssh_cmd(rest),
        "version" | "-v" | "--version" => version(rest),
        other => {
            eprintln!("sparktop: unknown command {other:?}\n");
            let _ = print_usage(&mut io::stderr());
            2
        }
    }
}

/// Writes the top-level usage string to `w`.
pub fn print_usage<W: Write>(w: &mut W) -> io::Result<()> {
    write!(
        w,
        "usage: sparktop [command] [flags]\n\
         \n\
         commands:\n  \
         dashboard                       run the cluster dashboard (default)\n  \
         deploy   <ssh-target>...        install node_exporter + dcgm-exporter on the targets\n  \
         teardown <ssh-target>...        stop the exporter stack (--purge also removes remote dir)\n  \
         health   <host[:port]>...       probe exporter reachability (TCP + /metrics)\n  \
         version                         print version\n  \
         help                            show this help\n\
         \n\
         run 'sparktop <command> -h' for command-specific flags.\n"
    )
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn test_dispatch_help_and_version_and_unknown() {
        assert_eq!(dispatch(&["help".to_string()]), 0);
        assert_eq!(dispatch(&["--help".to_string()]), 0);
        assert_eq!(dispatch(&["version".to_string()]), 0);
        assert_eq!(dispatch(&["unknown-cmd".to_string()]), 2);
    }

    #[test]
    fn test_subcommand_missing_args_exit_code_2() {
        assert_eq!(deploy(&[]), 2);
        assert_eq!(teardown(&[]), 2);
        assert_eq!(health(&[]), 2);
    }

    #[test]
    fn test_parse_health_spec() {
        assert_eq!(
            parse_health_spec("spark-01"),
            ("spark-01".to_string(), vec![9100, 9400])
        );
        assert_eq!(
            parse_health_spec("me@spark-01:9400"),
            ("spark-01".to_string(), vec![9400])
        );
        assert_eq!(service_label(9100), "node");
        assert_eq!(service_label(9400), "gpu");
        assert_eq!(service_label(8000), "");
        assert_eq!(
            summarize(b"DCGM_FI_DEV_GPU_UTIL 50\n", 9400),
            "GPU metrics present"
        );
        assert_eq!(
            summarize(b"node_cpu_seconds_total 100\n", 9100),
            "node metrics present"
        );
    }

    #[test]
    fn test_parse_dashboard_flags_single_and_double_dash() {
        let args = vec![
            "-nodes".to_string(),
            "spark-01=10.0.0.1,spark-02=10.0.0.2".to_string(),
            "--interval=1s".to_string(),
            "-theme".to_string(),
            "dracula".to_string(),
            "-vllm-port".to_string(),
            "8000".to_string(),
            "--mock".to_string(),
        ];
        let flags = parse_dashboard_flags(&args).unwrap();
        assert_eq!(flags.nodes, "spark-01=10.0.0.1,spark-02=10.0.0.2");
        assert_eq!(flags.interval, Some(Duration::from_secs(1)));
        assert_eq!(flags.theme, "dracula");
        assert_eq!(flags.vllm_port, 8000);
        assert!(flags.mock);

        let cfg = resolve_dashboard_config(&flags).unwrap();
        assert_eq!(cfg.nodes.len(), 2);
        assert_eq!(cfg.nodes[0].vllm_port, 8000);
        assert_eq!(cfg.theme, "dracula");
        assert_eq!(cfg.poll_every(), Duration::from_secs(1));
    }

    #[test]
    fn test_health_check_one_against_local_server() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::thread;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        thread::spawn(move || {
            for mut s in listener.incoming().take(2).flatten() {
                let mut req = [0u8; 256];
                let n = s.read(&mut req).unwrap_or(0);
                if n > 0 {
                    let body = "node_cpu_seconds_total 42\n";
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = s.write_all(resp.as_bytes());
                }
            }
        });

        assert!(check_one("127.0.0.1", port, Duration::from_secs(2)));
    }
}
