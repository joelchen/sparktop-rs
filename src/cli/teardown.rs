//! `sparktop teardown` subcommand: stops the exporter stack on each target over SSH.

use crate::cli::ssh::{REMOTE_DIR, ssh_run};

fn print_usage() {
    eprint!(
        "usage: sparktop teardown [--purge] <ssh-target> [<ssh-target> ...]\n  \
         -purge\n    \talso delete the remote ~/{REMOTE_DIR} directory\n"
    );
}

/// Stops the exporter stack on each target, optionally purging the remote directory.
pub fn teardown(args: &[String]) -> i32 {
    let mut purge = false;
    let mut targets = Vec::new();
    let mut parsing_flags = true;

    for arg in args {
        if parsing_flags && arg == "--" {
            parsing_flags = false;
            continue;
        }
        if parsing_flags && (arg == "-h" || arg == "--help") {
            print_usage();
            return 2;
        }
        if parsing_flags
            && (arg == "-purge"
                || arg == "--purge"
                || arg == "-purge=true"
                || arg == "--purge=true")
        {
            purge = true;
            continue;
        }
        if parsing_flags && (arg == "-purge=false" || arg == "--purge=false") {
            purge = false;
            continue;
        }
        if parsing_flags && arg.starts_with('-') {
            eprintln!("flag provided but not defined: {arg}");
            print_usage();
            return 2;
        }
        parsing_flags = false;
        targets.push(arg.clone());
    }

    if targets.is_empty() {
        print_usage();
        return 2;
    }

    let mut failed = 0usize;
    for t in &targets {
        println!("==> [{t}] stopping exporter stack");
        if let Err(err) = ssh_run(t, &format!("cd ~/{REMOTE_DIR} && docker compose down")) {
            eprintln!("    (compose down failed: {err} — stack may already be gone)");
        }
        if purge {
            println!("==> [{t}] removing ~/{REMOTE_DIR}");
            if let Err(err) = ssh_run(t, &format!("rm -rf ~/{REMOTE_DIR}")) {
                eprintln!("    purge failed: {err}");
                failed += 1;
            }
        }
        println!();
    }

    if failed > 0 {
        return 1;
    }
    println!("Done.");
    0
}
