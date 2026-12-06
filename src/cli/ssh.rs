//! System `ssh` subprocess wrappers for remote exporter lifecycle commands.

use std::io::{self, Write};
use std::process::{Command, Stdio};

/// Remote directory on each DGX Spark node where `docker-compose.yml` is deployed.
pub const REMOTE_DIR: &str = "sparktop-exporters";

/// Runs a single command on `target` over `ssh`, streaming its output to stdout/stderr.
pub fn ssh_run(target: &str, remote_cmd: &str) -> io::Result<()> {
    let status = Command::new("ssh")
        .arg(target)
        .arg(remote_cmd)
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .status()?;
    if !status.success() {
        return Err(io::Error::other(format!("ssh exited with status {status}")));
    }
    Ok(())
}

/// Runs `remote_cmd` on `target` over `ssh` with `stdin` fed from `input`.
pub fn ssh_pipe(target: &str, remote_cmd: &str, input: &[u8]) -> io::Result<()> {
    let mut child = Command::new("ssh")
        .arg(target)
        .arg(remote_cmd)
        .stdin(Stdio::piped())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .spawn()?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(input)?;
    }

    let status = child.wait()?;
    if !status.success() {
        return Err(io::Error::other(format!("ssh exited with status {status}")));
    }
    Ok(())
}

/// Runs an interactive `ssh` session or remote command (`sparktop ssh <target> [cmd...]`).
pub fn ssh_cmd(args: &[String]) -> i32 {
    if args.is_empty() || args[0] == "-h" || args[0] == "--help" {
        eprintln!("usage: sparktop ssh <ssh-target> [command...]");
        return 2;
    }
    let target = &args[0];
    let remote_cmd = args[1..].join(" ");
    let res = if remote_cmd.is_empty() {
        Command::new("ssh")
            .arg(target)
            .stdin(Stdio::inherit())
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit())
            .status()
            .and_then(|s| {
                if s.success() {
                    Ok(())
                } else {
                    Err(io::Error::other(format!("ssh exited with status {s}")))
                }
            })
    } else {
        ssh_run(target, &remote_cmd)
    };
    match res {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("sparktop ssh: {e}");
            1
        }
    }
}
