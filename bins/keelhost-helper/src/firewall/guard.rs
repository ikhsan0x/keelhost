//! Blocks addresses that keep failing to log in over SSH (ADR-0028).
//!
//! The panel can turn this off and lift a block, but it cannot block
//! anyone: an address gets on the list only through what sshd itself wrote
//! to the journal. Addresses with a login that worked in the last 30 days
//! never get there.

mod attempts;
mod log;
mod table;

use std::io::{BufRead, BufReader};
use std::process::{Child, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use kh_protocol::{IpNet, SshBlock, SshGuardState};
use serde_json::Value;

use attempts::{Attempts, Source, TRUSTED_FOR, Verdict, WINDOW};
use log::Outcome;

use super::saved::{self, Saved};
use super::{FirewallConfig, FirewallError, Result, detect, run_nft};

/// Present while the owner has the guard turned off.
const OFF: &str = "ssh-guard.off";

#[derive(Debug)]
pub struct SshGuard {
    config: FirewallConfig,
    attempts: Mutex<Attempts>,
    /// The journal is being read right now.
    reading: AtomicBool,
}

impl SshGuard {
    pub(super) fn new(config: FirewallConfig) -> Self {
        Self {
            config,
            attempts: Mutex::default(),
            reading: AtomicBool::new(false),
        }
    }

    pub fn status(&self) -> Result<SshGuardState> {
        let _files = saved::lock(&self.config.dir)?;
        self.state()
    }

    pub fn set(&self, enabled: bool) -> Result<SshGuardState> {
        let _files = saved::lock(&self.config.dir)?;
        let off = self.config.dir.join(OFF);
        if enabled {
            match std::fs::remove_file(&off) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
                _ => {}
            }
        } else {
            std::fs::write(&off, "")?;
        }
        self.ensure()?;
        self.state()
    }

    /// Lifts the block on `net`, or on the network it is in.
    pub fn release(&self, net: IpNet) -> Result<SshGuardState> {
        let _files = saved::lock(&self.config.dir)?;
        let source = Source::of(net.addr());
        if self.enabled() {
            self.ensure()?;
            run_nft(&self.config, &table::unblock(source))?;
        }
        self.attempts().forgive(source);
        self.state()
    }

    /// Makes sure that the kernel has the rules with today's SSH ports, or
    /// none while the guard is off.
    pub fn check(&self) -> Result<()> {
        let _files = saved::lock(&self.config.dir)?;
        self.ensure()
    }

    fn enabled(&self) -> bool {
        !self.config.dir.join(OFF).exists()
    }

    fn attempts(&self) -> std::sync::MutexGuard<'_, Attempts> {
        self.attempts.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn ensure(&self) -> Result<()> {
        let have = self.listed()?;
        if !self.enabled() {
            return match have {
                Some(_) => run_nft(&self.config, &table::remove()),
                None => Ok(()),
            };
        }
        // A damaged rules file is the firewall's problem, not a reason to
        // stop here; nor is a server whose SSH port cannot be found.
        let known = Saved::load(&self.config.dir).map_or(Vec::new(), |s| s.ssh_ports);
        let mut ports = detect::ssh_ports(&self.config, &known);
        if ports.is_empty() {
            ports.push(22);
        }
        if have.is_some_and(|h| h.mark == Some(table::mark(&ports))) {
            return Ok(());
        }
        run_nft(&self.config, &table::build(&ports))
    }

    fn listed(&self) -> Result<Option<table::Listed>> {
        let out = detect::command(&self.config.nft)
            .args(["-j", "list", "table"])
            .args(table::TABLE.split(' '))
            .output()
            .map_err(|e| super::nft_missing(&self.config, &e))?;
        if !out.status.success() {
            return Ok(None);
        }
        Ok(table::parse(&String::from_utf8_lossy(&out.stdout)))
    }

    fn state(&self) -> Result<SshGuardState> {
        let enabled = self.enabled();
        let mut blocked: Vec<SshBlock> = self.listed()?.unwrap_or_default().blocked;
        let total = u32::try_from(blocked.len()).unwrap_or(u32::MAX);
        blocked.truncate(SshGuardState::MAX_LISTED);
        Ok(SshGuardState {
            enabled,
            watching: enabled && self.reading.load(Ordering::Relaxed),
            blocked,
            total,
        })
    }

    /// Follows sshd's messages in the journal for as long as the helper
    /// lives.
    pub fn watch(&self) {
        let mut seen = 0;
        loop {
            self.learn();
            if let Err(e) = self.follow(&mut seen) {
                super::log(&format!("reading the SSH log: {e}"));
            }
            self.reading.store(false, Ordering::Relaxed);
            std::thread::sleep(self.config.check_every.min(Duration::from_secs(5)));
        }
    }

    /// Looks up who logged in lately, before anyone is blocked.
    fn learn(&self) {
        let days = TRUSTED_FOR.as_secs() / 86_400;
        let result = self.journal(&[&format!("--since=-{days}days"), "--grep=^Accepted "]);
        let read = result.map(|mut child| {
            for (at, message) in entries(&mut child) {
                if let Some(l) = log::parse(&message)
                    && l.outcome == Outcome::Accepted
                {
                    self.attempts().trust(l.from, at / 1_000_000);
                }
            }
            let _ = child.wait();
        });
        if let Err(e) = read {
            super::log(&format!("reading earlier SSH logins: {e}"));
        }
    }

    /// Reads from shortly before now, so failures from just before a
    /// restart of the helper count too. `seen` is the time of the last
    /// message, to not count one twice after the journal ended.
    fn follow(&self, seen: &mut u64) -> std::io::Result<()> {
        let since = format!("--since=-{}s", WINDOW.as_secs());
        let mut child = self.journal(&["--follow", "--lines=all", &since])?;
        self.reading.store(true, Ordering::Relaxed);
        let before = *seen;
        for (at, message) in entries(&mut child) {
            *seen = at.max(*seen);
            if at <= before {
                continue;
            }
            let verdict =
                log::parse(&message).and_then(|login| self.attempts().note(login, at / 1_000_000));
            if let Some(verdict) = verdict
                && let Err(e) = self.act(verdict)
            {
                super::log(&format!("blocking an address: {e}"));
            }
        }
        let status = child.wait()?;
        Err(std::io::Error::other(format!(
            "journalctl ended ({status})"
        )))
    }

    fn act(&self, verdict: Verdict) -> Result<()> {
        let _files = saved::lock(&self.config.dir)?;
        if !self.enabled() {
            return Ok(());
        }
        self.ensure()?;
        match verdict {
            Verdict::Block(source, time) => {
                super::log(&format!(
                    "{} failed to log in over SSH {} times; blocked for {} minutes",
                    source.address(),
                    attempts::LIMIT,
                    time.as_secs() / 60
                ));
                run_nft(&self.config, &table::block(source, time))
            }
            Verdict::Release(source) => run_nft(&self.config, &table::unblock(source)),
        }
    }

    /// Fields that start with `_` come from the kernel and journald, so no
    /// other program can write messages that pass this filter. sshd's login
    /// code runs as root, also where it reports for its unprivileged part.
    fn journal(&self, args: &[&str]) -> std::io::Result<Child> {
        detect::command(&self.config.journalctl)
            .args([
                "--quiet",
                "--no-pager",
                "--output=json",
                "--output-fields=MESSAGE",
            ])
            .args(args)
            // OpenSSH 9.8 moved logins to a program of their own.
            .args(["_UID=0", "_COMM=sshd", "+", "_UID=0", "_COMM=sshd-session"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
    }
}

/// Time in microseconds and text of each message, until journalctl ends.
fn entries(child: &mut Child) -> impl Iterator<Item = (u64, String)> + use<> {
    let lines = child.stdout.take().map(|o| BufReader::new(o).lines());
    lines
        .into_iter()
        .flatten()
        .map_while(std::io::Result::ok)
        .filter_map(|line| {
            let entry: Value = serde_json::from_str(&line).ok()?;
            let at = entry.get("__REALTIME_TIMESTAMP")?.as_str()?.parse().ok()?;
            Some((at, entry.get("MESSAGE")?.as_str()?.to_owned()))
        })
}

impl From<FirewallError> for std::io::Error {
    fn from(e: FirewallError) -> Self {
        std::io::Error::other(e)
    }
}
