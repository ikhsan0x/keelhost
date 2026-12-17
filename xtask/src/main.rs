//! `cargo xtask <task>` — repository automation.
//!
//! Tasks:
//!   lint-arch   enforce crate dependency rules (fails the build on violation)

use std::path::PathBuf;
use std::process::ExitCode;

mod lint_arch;

const USAGE: &str = "usage: cargo xtask <task>

tasks:
  lint-arch   check crate dependency rules from `cargo metadata`
  help        show this message";

fn repo_root() -> PathBuf {
    // xtask lives one level below the repo root.
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

fn main() -> ExitCode {
    let task = std::env::args().nth(1);
    match task.as_deref() {
        Some("lint-arch") => match lint_arch::run(&repo_root()) {
            Ok(violations) if violations.is_empty() => {
                eprintln!("lint-arch: ok");
                ExitCode::SUCCESS
            }
            Ok(violations) => {
                for v in &violations {
                    eprintln!("lint-arch: {v}");
                }
                eprintln!("lint-arch: {} violation(s)", violations.len());
                ExitCode::FAILURE
            }
            Err(e) => {
                eprintln!("lint-arch: {e:#}");
                ExitCode::FAILURE
            }
        },
        None | Some("help") | Some("--help") | Some("-h") => {
            eprintln!("{USAGE}");
            ExitCode::SUCCESS
        }
        Some(other) => {
            eprintln!("unknown task {other:?}\n\n{USAGE}");
            ExitCode::FAILURE
        }
    }
}
