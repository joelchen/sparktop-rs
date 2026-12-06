//! `sparktop-rs`: Terminal dashboard and operational CLI for NVIDIA DGX Spark (GB10) clusters.

#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used))]

pub mod cli;
pub mod config;
pub mod exporters;
pub mod metrics;
pub mod ui;

pub use exporters as deploy;
pub use ui as tui;
