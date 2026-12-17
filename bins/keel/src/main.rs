//! `keel`: break-glass admin CLI, run as root over SSH.
//!
//! Planned commands: `keel recover`, `keel lockdown`, `keel ai off`.

use std::process::ExitCode;

const USAGE: &str = "usage: keel <command>

commands:
  recover     reset the owner account and MFA (audited, notifies)
  lockdown    revoke sessions and MCP tokens, disable AI, freeze deploys
  ai off      disable every AI feature immediately
  help        show this message";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    match words.as_slice() {
        [] | ["help"] | ["--help"] | ["-h"] => {
            eprintln!("{USAGE}");
            ExitCode::SUCCESS
        }
        ["recover"] | ["lockdown"] | ["ai", "off"] => {
            eprintln!(
                "keel {}: not implemented yet (phase 0 skeleton)",
                words.join(" ")
            );
            ExitCode::from(2)
        }
        _ => {
            eprintln!("unknown command: {}\n\n{USAGE}", words.join(" "));
            ExitCode::from(64)
        }
    }
}
