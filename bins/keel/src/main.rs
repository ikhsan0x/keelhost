//! `keel`: break-glass admin CLI, run on the server over SSH.
//!
//! `lockdown` comes in a later phase; the rest works today.

mod mcp;
mod restore;
mod ssh;
mod update;

use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::Context;
use kh_secrets::{MasterKey, Token};
use kh_store::Store;

const USAGE: &str = "usage: keel <command>

commands:
  bootstrap-token  print a one-time token for first-account setup (valid 30 minutes)
  recover          print a one-time token to reset the owner account (valid 30
                   minutes) and sign out every session; the panel's /recover
                   page then sets a new password and authenticator
  gen-master-key   print a new random master key (hex) for systemd-creds
  version          print the installed version
  update [--check] [--version X.Y.Z] [--from DIR]
                   install a newer signed release; goes back by itself if it
                   does not come up (root). --check only looks
  update rollback [--yes]
                   go back to the version before the last update (root)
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
  firewall status  show the server's firewall and its open ports (root)
  firewall on      turn it on; only while you are logged in over SSH (root)
  firewall off     turn it off, for example from the provider's console when
                   a port you need is closed (root)
  firewall unblock ADDRESS
                   let an address that was blocked after failed SSH logins
                   try again (root)
  lockdown         revoke sessions and MCP tokens, disable AI, freeze deploys
  ai off           turn every AI feature off at once; nothing more is sent
                   to the provider, `keel mcp` answers nothing, and no plan
                   of an AI starts another step
  ai on            turn them on again
  ai status        show whether they are on
  mcp              connect an AI app such as Claude, which starts this over
                   SSH (docs/runbooks/mcp.md)
  mcp token        store the API token that `keel mcp` uses
  help             show this message

environment:
  KEELHOST_STATE_DIR  where state.db lives (default /var/lib/keelhost)
  KEELHOST_ETC_DIR    where master-key.cred lives (default /etc/keelhost)
  KEELHOST_RESTIC     the restic binary (default /usr/bin/restic)
  KEELHOST_LISTEN     where the panel listens (default 127.0.0.1:8470; mcp)
  KEELHOST_MCP_TOKEN_FILE
                      the token of `keel mcp` (default
                      ~/.config/keelhost/mcp-token)

  snapshots and restore read the repository from KEELHOST_BACKUP_ENDPOINT,
  KEELHOST_BACKUP_BUCKET, KEELHOST_BACKUP_PREFIX, KEELHOST_BACKUP_REGION,
  KEELHOST_BACKUP_ACCESS_KEY_ID, KEELHOST_BACKUP_SECRET_ACCESS_KEY and
  KEELHOST_BACKUP_PASSWORD.";

/// The same directory as in the systemd units.
const FIREWALL_DIR: &str = "/var/lib/keelhost-firewall";

const TOKEN_TTL_SECS: i64 = 30 * 60;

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
fn check_owner(db: &Path, command: &str) -> anyhow::Result<()> {
    let meta = std::fs::metadata(db).with_context(|| {
        format!(
            "{} not found; start the keelhost service once first",
            db.display()
        )
    })?;
    if let Some(me) = euid() {
        anyhow::ensure!(
            me == meta.uid(),
            "run this as the owner of {} (for example: sudo -u keelhost keel {command})",
            db.display()
        );
    }
    Ok(())
}

#[allow(clippy::print_stdout, reason = "the token is this command's output")]
fn bootstrap_token() -> anyhow::Result<()> {
    let db = state_db();
    check_owner(&db, "bootstrap-token")?;
    let store = Store::open(&db).with_context(|| format!("opening {}", db.display()))?;
    anyhow::ensure!(
        store.user_count()? == 0,
        "setup is already done; use `keel recover` to reset the owner account"
    );
    let token = Token::generate()?;
    let expires = kh_store::now() + TOKEN_TTL_SECS;
    store.create_bootstrap_token(&token.hash(), expires)?;
    store.audit("keel", "bootstrap_token.created", "", "")?;
    println!("{}", token.expose());
    eprintln!("Paste this into the setup page within 30 minutes. It works once.");
    Ok(())
}

#[allow(clippy::print_stdout, reason = "the answer is this command's output")]
fn ai(word: &str) -> anyhow::Result<()> {
    let db = state_db();
    check_owner(&db, &format!("ai {word}"))?;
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

/// Stores a token that lets the panel reset the owner account. The panel
/// does the reset itself, because only it holds the master key that seals
/// the new authenticator.
fn recovery_token(db: &Path) -> anyhow::Result<(Token, String)> {
    let store = Store::open(db).with_context(|| format!("opening {}", db.display()))?;
    let (_, username) = store
        .owner()?
        .context("there is no account yet; use `keel bootstrap-token` for first setup")?;
    let token = Token::generate()?;
    store.create_recovery_token(&token.hash(), kh_store::now() + TOKEN_TTL_SECS)?;
    store.audit("keel", "auth.recovery_start", &username, "")?;
    Ok((token, username))
}

#[allow(clippy::print_stdout, reason = "the token is this command's output")]
fn recover() -> anyhow::Result<()> {
    let db = state_db();
    check_owner(&db, "recover")?;
    let (token, username) = recovery_token(&db)?;
    println!("{}", token.expose());
    eprintln!(
        "Every session of {username} is signed out and every API token has ended. Open the panel's /recover page \
         (http://localhost:8470/recover through the SSH tunnel) and paste this within \
         30 minutes. It works once.\n\
         The old password, authenticator, recovery codes and passkeys keep working \
         until you finish there."
    );
    Ok(())
}

#[allow(clippy::print_stdout, reason = "the key is this command's output")]
fn gen_master_key() -> anyhow::Result<()> {
    let key = MasterKey::generate()?;
    println!("{}", key.to_hex().as_str());
    Ok(())
}

/// Only the number: `keel update` of other versions reads it.
#[allow(clippy::print_stdout, reason = "the version is this command's output")]
fn version() -> anyhow::Result<()> {
    println!("{}", env!("CARGO_PKG_VERSION"));
    Ok(())
}

fn run(words: &[&str]) -> anyhow::Result<ExitCode> {
    match words {
        [] | ["help"] | ["--help"] | ["-h"] => {
            eprintln!("{USAGE}");
            Ok(ExitCode::SUCCESS)
        }
        ["bootstrap-token"] => bootstrap_token().map(|()| ExitCode::SUCCESS),
        ["recover"] => recover().map(|()| ExitCode::SUCCESS),
        ["gen-master-key"] => gen_master_key().map(|()| ExitCode::SUCCESS),
        ["version" | "--version"] => version().map(|()| ExitCode::SUCCESS),
        ["update", rest @ ..] => update::run(rest).map(|()| ExitCode::SUCCESS),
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
        ["firewall", word @ ("status" | "on" | "off")] => firewall(&[word]),
        ["firewall", "unblock", address] => firewall(&["unblock", address]),
        ["ai", word @ ("on" | "off" | "status")] => ai(word).map(|()| ExitCode::SUCCESS),
        ["mcp"] | ["mcp", "token"] => block_on(mcp::run(&words[1..])).map(|()| ExitCode::SUCCESS),
        ["lockdown"] => {
            eprintln!("keel {}: not implemented yet", words.join(" "));
            Ok(ExitCode::from(2))
        }
        _ => {
            eprintln!("unknown command: {}\n\n{USAGE}", words.join(" "));
            Ok(ExitCode::from(64))
        }
    }
}

/// The helper's own program does the work, so there is one place that
/// writes firewall rules. It needs neither the panel nor a running helper.
fn firewall(words: &[&str]) -> anyhow::Result<ExitCode> {
    anyhow::ensure!(
        euid() == Some(0),
        "run this as root (sudo keel firewall {})",
        words.join(" ")
    );
    let helper = std::env::current_exe()
        .context("finding the keel binary")?
        .with_file_name("keelhost-helper");
    let status = std::process::Command::new(&helper)
        .arg("firewall")
        .args(words)
        .args(["--firewall-dir", FIREWALL_DIR])
        .status()
        .with_context(|| format!("running {}", helper.display()))?;
    Ok(if status.success() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recover_needs_an_account_and_makes_one_token() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("state.db");
        let store = Store::open(&db).unwrap();
        assert!(recovery_token(&db).is_err(), "nothing to recover");
        store
            .create_bootstrap_token("bt", kh_store::now() + 60)
            .unwrap();
        store
            .create_first_user("bt", "kevin", "h", b"s", &[], kh_store::now())
            .unwrap();
        let (first, username) = recovery_token(&db).unwrap();
        assert_eq!(username, "kevin");
        let (second, _) = recovery_token(&db).unwrap();
        let valid = |t: &Token| {
            let row = store.recovery_token(&t.hash(), kh_store::now()).unwrap();
            row.is_some()
        };
        assert!(!valid(&first), "a newer token replaces it");
        assert!(valid(&second));
        let log = store.recent_audit(1).unwrap();
        assert_eq!(log[0].action, "auth.recovery_start");
        assert!(!format!("{log:?}").contains(second.expose()));
    }
}
