//! `sparktop` binary entrypoint.

#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used))]

use std::env;
use std::process;

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    process::exit(sparktop_rs::cli::dispatch(&args));
}
