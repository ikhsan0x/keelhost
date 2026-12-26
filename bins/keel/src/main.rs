//! `keel`: break-glass admin CLI, run on the server over SSH.
//!
//! `recover` and `lockdown` come in later phases; the rest works today.

mod restore;
mod ssh;

use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::Context;
use kh_secrets::{MasterKey, Token};
use kh_store::Store;

const USAGE: &str = "usage: keel <command>

commands:
  bootstrap-token  print a one-time token for first-account setup (valid 30 minutes)
  gen-master-key   print a new random master key (hex) for systemd-creds
  snapshots        list the off-site backups (root)
  restore [SNAPSHOT|latest] [--apply]
                   fetch a backup and check it; with --apply, replace
                   state.db and the master key (root, panel stopped)
  ssh status       show the SSH login settings and who can log in with a key
  ssh harden [--root-login no|prohibit-password] [--minutes N] [--dry-run]
                   key-only SSH logins; rolls back after N minutes (default
                   10) unless confirmed (root)
  ssh confirm      keep the hardened settings; run from a NEW SSH login (root)
  ssh rollback     remove the Keelhost SSH settings (root)
  recover          reset the owner account and MFA (audited, notifies)
  lockdown         revoke sessions and MCP tokens, disable AI, freeze deploys
  ai off           turn every AI feature off at once; nothing more is sent
                   to the provider and no plan of the AI starts another step
  ai on            turn them on again
  ai status        show whether they are on
  help             show this message

environment:
  KEELHOST_STATE_DIR  where state.db lives (default /var/lib/keelhost)
  KEELHOST_ETC_DIR    where master-key.cred lives (default /etc/keelhost)
  KEELHOST_RESTIC     the restic binary (default /usr/bin/restic)

  snapshots and restore read the repository from KEELHOST_BACKUP_ENDPOINT,
  KEELHOST_BACKUP_BUCKET, KEELHOST_BACKUP_PREFIX, KEELHOST_BACKUP_REGION,
  KEELHOST_BACKUP_ACCESS_KEY_ID, KEELHOST_BACKUP_SECRET_ACCESS_KEY and
  KEELHOST_BACKUP_PASSWORD.";

const BOOTSTRAP_TTL_SECS: i64 = 30 * 60;

fn state_db() -> PathBuf {
    std::env::var_os("KEELHOST_STATE_DIR")
        .map_or_else(|| PathBuf::from("/var/lib/keelhost"), PathBuf::from)
        .join("state.db")
}

/// Effective uid of this process: `/proc/self` is owned by it.
fn euid() -> Option<u32> {
    std::fs::metadata("/proc/self").ok().map(|m| m.uid())
}

/// Refuses to touch `state.db` as a different user than its owner, so root
/// never leaves root-owned WAL files the panel cannot open.
fn check_owner(db: &Path) -> anyhow::Result<()> {
    let meta = std::fs::metadata(db).with_context(|| {
        format!(
            "{} not found; start the keelhost service once first",
            db.display()
        )
    })?;
    if let Some(me) = euid() {
        anyhow::ensure!(
            me == meta.uid(),
            "run this as the owner of {} (for example: sudo -u keelhost keel bootstrap-token)",
            db.display()
        );
    }
    Ok(())
}

#[allow(clippy::print_stdout, reason = "the token is this command's output")]
fn bootstrap_token() -> anyhow::Result<()> {
    let db = state_db();
    check_owner(&db)?;
    let store = Store::open(&db).with_context(|| format!("opening {}", db.display()))?;
    anyhow::ensure!(
        store.user_count()? == 0,
        "setup is already done; use `keel recover` to reset the owner account"
    );
    let token = Token::generate()?;
    let expires = kh_store::now() + BOOTSTRAP_TTL_SECS;
    store.create_bootstrap_token(&token.hash(), expires)?;
    store.audit("keel", "bootstrap_token.created", "", "")?;
    println!("{}", token.expose());
    eprintln!("Paste this into the setup page within 30 minutes. It works once.");
    Ok(())
}

#[allow(clippy::print_stdout, reason = "the answer is this command's output")]
fn ai(word: &str) -> anyhow::Result<()> {
    let db = state_db();
    check_owner(&db)?;
    let store = Store::open(&db).with_context(|| format!("opening {}", db.display()))?;
    // The panel reads the switch before every request to the provider and
    // before every step, so there is nothing to restart.
    match word {
        "off" => {
            store.set_ai_enabled(false)?;
            store.audit("keel", "assistant.off", "", "")?;
        }
        "on" => {
            store.set_ai_enabled(true)?;
            store.audit("keel", "assistant.on", "", "")?;
        }
        _ => {}
    }
    let state = if store.ai_enabled()? { "on" } else { "off" };
    println!("AI features are {state}.");
    Ok(())
}

#[allow(clippy::print_stdout, reason = "the key is this command's output")]
fn gen_master_key() -> anyhow::Result<()> {
    let key = MasterKey::generate()?;
    println!("{}", key.to_hex().as_str());
    Ok(())
}

fn run(words: &[&str]) -> anyhow::Result<ExitCode> {
    match words {
        [] | ["help"] | ["--help"] | ["-h"] => {
            eprintln!("{USAGE}");
            Ok(ExitCode::SUCCESS)
        }
        ["bootstrap-token"] => bootstrap_token().map(|()| ExitCode::SUCCESS),
        ["gen-master-key"] => gen_master_key().map(|()| ExitCode::SUCCESS),
        ["snapshots"] => {
            let settings = restore::Settings::from_env();
            block_on(restore::snapshots(&settings)).map(|()| ExitCode::SUCCESS)
        }
        ["restore", rest @ ..] => {
            let apply = rest.contains(&"--apply");
            let picked: Vec<&&str> = rest.iter().filter(|w| **w != "--apply").collect();
            let wanted = match picked.as_slice() {
                [] => "latest",
                [one] if !one.starts_with('-') => one,
                _ => {
                    eprintln!("{USAGE}");
                    return Ok(ExitCode::from(64));
                }
            };
            let settings = restore::Settings::from_env();
            block_on(restore::restore(&settings, wanted, apply)).map(|()| ExitCode::SUCCESS)
        }
        ["ssh", rest @ ..] => ssh::run(&ssh::System::new()?, rest).map(|()| ExitCode::SUCCESS),
        ["ai", word @ ("on" | "off" | "status")] => ai(word).map(|()| ExitCode::SUCCESS),
        ["recover"] | ["lockdown"] => {
            eprintln!("keel {}: not implemented yet", words.join(" "));
            Ok(ExitCode::from(2))
        }
        _ => {
            eprintln!("unknown command: {}\n\n{USAGE}", words.join(" "));
            Ok(ExitCode::from(64))
        }
    }
}

fn block_on<T>(f: impl std::future::Future<Output = anyhow::Result<T>>) -> anyhow::Result<T> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .context("starting the runtime")?
        .block_on(f)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    match run(&words) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("keel: {e:#}");
            ExitCode::FAILURE
        }
    }
}
