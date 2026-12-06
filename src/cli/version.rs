//! `sparktop version` subcommand.

/// Build version string (defaults to `"dev"` unless overridden at compile time).
pub const VERSION: &str = match option_env!("SPARKTOP_VERSION") {
    Some(v) => v,
    None => "dev",
};

/// Optional git commit hash set at compile time.
pub const COMMIT: &str = match option_env!("SPARKTOP_COMMIT") {
    Some(c) => c,
    None => "",
};

/// Optional UTC build timestamp set at compile time.
pub const BUILD_DATE: &str = match option_env!("SPARKTOP_BUILD_DATE") {
    Some(d) => d,
    None => "",
};

use std::fmt::Write as _;

/// Formats the version line identically to Go's `cli.Version`.
pub fn format_version(ver: &str, commit: &str, build_date: &str) -> String {
    let mut out = format!("sparktop {ver}");
    if !commit.is_empty() {
        let _ = write!(out, " ({commit}");
        if !build_date.is_empty() {
            let _ = write!(out, ", {build_date}");
        }
        out.push(')');
    }
    out
}

/// Prints the build version and returns exit code `0`.
pub fn version(_args: &[String]) -> i32 {
    println!("{}", format_version(VERSION, COMMIT, BUILD_DATE));
    0
}
