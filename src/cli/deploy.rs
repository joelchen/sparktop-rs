//! `sparktop deploy` subcommand: uploads and starts `node_exporter` + `dcgm-exporter` over SSH.

use crate::cli::ssh::{REMOTE_DIR, ssh_pipe, ssh_run};
use crate::exporters::COMPOSE_YAML;

fn print_usage() {
    eprint!(
        "usage: sparktop deploy <ssh-target> [<ssh-target> ...]\n\
         example: sparktop deploy me@spark-01 me@spark-02\n"
    );
}

/// Uploads the embedded exporter `docker-compose.yml` to each target and brings the stack up.
pub fn deploy(args: &[String]) -> i32 {
    let mut targets = Vec::new();
    for arg in args {
        if arg == "-h" || arg == "--help" {
            print_usage();
            return 2;
        }
        if arg.starts_with('-') {
            eprintln!("flag provided but not defined: {arg}");
            print_usage();
            return 2;
        }
        targets.push(arg.clone());
    }

    if targets.is_empty() {
        print_usage();
        return 2;
    }

    let mut failed = Vec::new();
    for t in &targets {
        if let Err(err) = deploy_one(t) {
            eprintln!("==> [{t}] FAILED: {err}\n");
            failed.push(t.clone());
            continue;
        }
        println!();
    }

    if !failed.is_empty() {
        eprintln!("deploy failed for {} target(s): {:?}", failed.len(), failed);
        return 1;
    }
    println!("Done. Configure sparktop to point at <host>:9100 and <host>:9400 for each node.");
    0
}

fn deploy_one(target: &str) -> Result<(), String> {
    println!("==> [{target}] preparing remote dir ~/{REMOTE_DIR}");
    ssh_run(target, &format!("mkdir -p ~/{REMOTE_DIR}")).map_err(|e| format!("mkdir: {e}"))?;

    println!("==> [{target}] uploading docker-compose.yml");
    ssh_pipe(
        target,
        &format!("cat > ~/{REMOTE_DIR}/docker-compose.yml"),
        COMPOSE_YAML,
    )
    .map_err(|e| format!("upload: {e}"))?;

    println!("==> [{target}] pulling images + starting");
    ssh_run(
        target,
        &format!("cd ~/{REMOTE_DIR} && docker compose pull --quiet && docker compose up -d"),
    )
    .map_err(|e| format!("docker compose up: {e}"))?;

    println!("==> [{target}] status");
    ssh_run(target, &format!("cd ~/{REMOTE_DIR} && docker compose ps")).map_err(|e| e.to_string())
}
