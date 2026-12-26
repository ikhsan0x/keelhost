//! `cargo xtask <task>` — repository automation.
//!
//! Tasks:
//!   lint-arch     enforce crate dependency rules (fails the build on violation)
//!   third-party   license texts and SBOM for a release

use std::path::{Path, PathBuf};
use std::process::ExitCode;

mod lint_arch;
mod third_party;

const USAGE: &str = "usage: cargo xtask <task>

tasks:
  lint-arch                check crate dependency rules from `cargo metadata`
  third-party CADDY OUT    write THIRD-PARTY-LICENSES.txt and sbom.cdx.json into
                           OUT, for the programs, the CADDY binary and the web UI
  help                     show this message";

fn repo_root() -> PathBuf {
    // xtask lives one level below the repo root. `cargo run` says where it
    // is now; the path from compile time can be of another checkout that
    // shares the target directory.
    std::env::var_os("CARGO_MANIFEST_DIR")
        .map_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")), PathBuf::from)
        .parent()
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

fn third_party(args: &[&str]) -> ExitCode {
    let [caddy, out] = args else {
        eprintln!("{USAGE}");
        return ExitCode::FAILURE;
    };
    match third_party::run(&repo_root(), Path::new(caddy), Path::new(out)) {
        Ok(count) => {
            eprintln!("third-party: {count} packages written to {out}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("third-party: {e:#}");
            ExitCode::FAILURE
        }
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    match words.first().copied() {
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
        Some("third-party") => third_party(&words[1..]),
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
