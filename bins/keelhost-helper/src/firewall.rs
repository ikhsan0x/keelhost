//! `firewall.*`: the server's own inbound firewall (ADR-0022).
//!
//! New rules start on trial. The helper keeps the time itself and goes
//! back to the saved rules unless the panel confirms the trial, so a rule
//! set that cuts the owner off is gone again a few minutes later. Only
//! confirmed rules are on disk: a helper that crashes, or a server that
//! restarts during a trial, comes back with the old ones.

pub mod command;
mod detect;
pub mod guard;
pub mod ruleset;
mod saved;

use std::io::Write;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime};

use kh_protocol::{ApplyFirewall, FirewallRules, FirewallState, Trial};

use guard::SshGuard;
use ruleset::Script;
use saved::Saved;

#[derive(Debug, Clone)]
pub struct FirewallConfig {
    /// Where the confirmed rules are kept; only root may enter it.
    pub dir: PathBuf,
    pub nft: PathBuf,
    pub sshd: PathBuf,
    pub systemctl: PathBuf,
    pub journalctl: PathBuf,
    pub proc_net: PathBuf,
    pub ufw_conf: PathBuf,
    /// How long new rules wait for their confirmation.
    pub trial: Duration,
    /// How often the helper looks whether the rules are still loaded and
    /// whether sshd moved to another port.
    pub check_every: Duration,
}

impl FirewallConfig {
    pub fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            nft: PathBuf::from("/usr/sbin/nft"),
            sshd: PathBuf::from("/usr/sbin/sshd"),
            systemctl: PathBuf::from("/usr/bin/systemctl"),
            journalctl: PathBuf::from("/usr/bin/journalctl"),
            proc_net: PathBuf::from("/proc/net"),
            ufw_conf: PathBuf::from("/etc/ufw/ufw.conf"),
            trial: Duration::from_secs(120),
            check_every: Duration::from_secs(30),
        }
    }
}

#[derive(Debug)]
pub enum FirewallError {
    /// The helper runs without `--firewall-dir`.
    Disabled,
    /// Another change is on trial, or the rules changed in the meantime.
    Conflict(String),
    /// The SSH ports are unknown, so turning on could lock the owner out.
    NoSshPort,
    /// `nft` refused or could not run.
    Nft(String),
    Io(std::io::Error),
}

impl std::fmt::Display for FirewallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FirewallError::Disabled => f.write_str("the helper runs without a firewall"),
            FirewallError::Conflict(m) => f.write_str(m),
            FirewallError::NoSshPort => f.write_str(
                "cannot tell which port SSH uses, so turning the firewall on could lock you out; \
                 check that `sudo sshd -T` works on the server",
            ),
            FirewallError::Nft(m) => write!(f, "nftables: {m}"),
            FirewallError::Io(e) => write!(f, "firewall files: {e}"),
        }
    }
}

impl std::error::Error for FirewallError {}

impl From<std::io::Error> for FirewallError {
    fn from(e: std::io::Error) -> Self {
        FirewallError::Io(e)
    }
}

type Result<T> = std::result::Result<T, FirewallError>;

/// Rules in use that nobody confirmed yet.
#[derive(Debug, Clone)]
struct Pending {
    id: u64,
    rules: FirewallRules,
    ssh_ports: Vec<u16>,
    until: Instant,
}

#[derive(Debug)]
pub struct Firewall {
    config: FirewallConfig,
    trial: Mutex<Option<Pending>>,
    /// Wakes [`Firewall::watch`] when a trial starts, to end it on time.
    started: Condvar,
    /// Blocks addresses that guess SSH passwords, whether the firewall is
    /// on or not.
    pub guard: SshGuard,
}

impl Firewall {
    pub fn new(config: FirewallConfig) -> Self {
        Self {
            guard: SshGuard::new(config.clone()),
            config,
            trial: Mutex::new(None),
            started: Condvar::new(),
        }
    }

    /// The guarded value is replaced whole, so a panic elsewhere cannot
    /// leave it half changed.
    fn trial(&self) -> MutexGuard<'_, Option<Pending>> {
        self.trial.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn status(&self) -> Result<FirewallState> {
        let trial = self.trial();
        let _files = saved::lock(&self.config.dir)?;
        self.state(&trial, &Saved::load(&self.config.dir)?)
    }

    /// Loads `req.rules` and starts their trial.
    pub fn apply(&self, req: &ApplyFirewall) -> Result<FirewallState> {
        let mut trial = self.trial();
        let _files = saved::lock(&self.config.dir)?;
        if trial.is_some() {
            return Err(FirewallError::Conflict(
                "keep or undo the change that is waiting first".into(),
            ));
        }
        let saved = Saved::load(&self.config.dir)?;
        if saved.revision != req.base {
            return Err(FirewallError::Conflict(
                "the firewall changed in the meantime; reload the page and try again".into(),
            ));
        }
        let ssh_ports = detect::ssh_ports(&self.config, &saved.ssh_ports);
        if req.rules.enabled && ssh_ports.is_empty() {
            return Err(FirewallError::NoSshPort);
        }
        self.load(&req.rules, &ssh_ports)?;
        *trial = Some(Pending {
            id: trial_id(),
            rules: req.rules.clone(),
            ssh_ports,
            until: Instant::now() + self.config.trial,
        });
        self.started.notify_all();
        self.state(&trial, &saved)
    }

    /// Saves the rules on trial.
    pub fn confirm(&self, id: u64) -> Result<FirewallState> {
        let mut trial = self.trial();
        let _files = saved::lock(&self.config.dir)?;
        let pending = running(&trial, id)?;
        if !self.is_loaded(&pending.rules, &pending.ssh_ports)? {
            return Err(FirewallError::Conflict(
                "these rules are no longer in use; undo the change and try again".into(),
            ));
        }
        let saved = Saved {
            revision: Saved::load(&self.config.dir)?.revision + 1,
            rules: pending.rules.clone(),
            ssh_ports: pending.ssh_ports.clone(),
        };
        saved.store(&self.config.dir)?;
        *trial = None;
        self.state(&trial, &saved)
    }

    /// Ends the trial and goes back to the saved rules.
    pub fn revert(&self, id: u64) -> Result<FirewallState> {
        let mut trial = self.trial();
        let _files = saved::lock(&self.config.dir)?;
        running(&trial, id)?;
        let saved = self.restore(&mut trial)?;
        self.state(&trial, &saved)
    }

    /// Undoes a trial that ran out, and otherwise makes sure that the
    /// kernel still has the saved rules with today's SSH ports.
    pub fn check(&self) -> Result<()> {
        let mut trial = self.trial();
        let _files = saved::lock(&self.config.dir)?;
        if let Some(pending) = &*trial {
            if Instant::now() < pending.until {
                return Ok(());
            }
            log("nobody confirmed the new firewall rules; going back to the saved ones");
            return self.restore(&mut trial).map(|_| ());
        }
        let mut saved = Saved::load(&self.config.dir)?;
        if saved.rules.enabled {
            let found = detect::ssh_ports(&self.config, &saved.ssh_ports);
            if found != saved.ssh_ports {
                log(&format!("SSH uses ports {found:?} now; keeping them open"));
                saved.ssh_ports = found;
                saved.store(&self.config.dir)?;
            }
        }
        if !self.is_loaded(&saved.rules, &saved.ssh_ports)? {
            log("the saved firewall rules were not loaded; loading them");
            self.load(&saved.rules, &saved.ssh_ports)?;
        }
        Ok(())
    }

    /// Runs [`Firewall::check`] for as long as the helper lives.
    pub fn watch(&self) {
        loop {
            if let Err(e) = self.check() {
                log(&format!("checking the firewall: {e}"));
            }
            if let Err(e) = self.guard.check() {
                log(&format!("checking the SSH guard: {e}"));
            }
            let trial = self.trial();
            let undo_in = trial
                .as_ref()
                .map(|t| t.until.saturating_duration_since(Instant::now()));
            // A failed undo must not turn into a busy loop.
            let wait = undo_in
                .map_or(self.config.check_every, |u| u.min(self.config.check_every))
                .max(Duration::from_millis(10));
            drop(
                self.started
                    .wait_timeout(trial, wait)
                    .unwrap_or_else(|e| e.into_inner()),
            );
        }
    }

    /// Loads the saved rules and forgets the trial. If even they cannot be
    /// loaded, the table goes: an open server beats one its owner cannot
    /// reach, and the next check tries again.
    fn restore(&self, trial: &mut Option<Pending>) -> Result<Saved> {
        let saved = Saved::load(&self.config.dir).and_then(|s| {
            self.load(&s.rules, &s.ssh_ports)
                .map(|()| s)
                .map_err(std::io::Error::other)
        });
        match saved {
            Ok(saved) => {
                *trial = None;
                Ok(saved)
            }
            Err(e) => {
                self.nft(&ruleset::remove())?;
                *trial = None;
                Err(e.into())
            }
        }
    }

    fn state(&self, trial: &Option<Pending>, saved: &Saved) -> Result<FirewallState> {
        let (rules, ssh_ports) = match trial {
            Some(t) => (&t.rules, &t.ssh_ports),
            None => (&saved.rules, &saved.ssh_ports),
        };
        Ok(FirewallState {
            revision: saved.revision,
            loaded: self.is_loaded(rules, ssh_ports)?,
            rules: rules.clone(),
            trial: trial.as_ref().map(|t| Trial {
                trial: t.id,
                seconds_left: seconds_left(t.until),
            }),
            // Before the first time it is turned on, show what would stay open.
            ssh_ports: if ssh_ports.is_empty() {
                detect::ssh_ports(&self.config, &[])
            } else {
                ssh_ports.clone()
            },
            listening: detect::listening(&self.config.proc_net),
            ufw: detect::ufw_active(&self.config.ufw_conf),
        })
    }

    fn load(&self, rules: &FirewallRules, ssh_ports: &[u16]) -> Result<()> {
        if !rules.enabled {
            return self.nft(&ruleset::remove());
        }
        if ssh_ports.is_empty() {
            return Err(FirewallError::NoSshPort);
        }
        let Script { text, .. } = ruleset::build(rules, ssh_ports);
        self.nft(&text)
    }

    /// True when the kernel's table is the one these rules make, or when
    /// they make none and there is none.
    fn is_loaded(&self, rules: &FirewallRules, ssh_ports: &[u16]) -> Result<bool> {
        let mut c = detect::command(&self.config.nft);
        c.args(["-t", "list", "table"])
            .args(ruleset::TABLE.split(' '));
        let out = c.output().map_err(|e| nft_missing(&self.config, &e))?;
        let listing = String::from_utf8_lossy(&out.stdout);
        if !rules.enabled {
            return Ok(!out.status.success());
        }
        let want = ruleset::build(rules, ssh_ports).mark;
        Ok(out.status.success() && ruleset::listed_mark(&listing) == Some(want.as_str()))
    }

    fn nft(&self, script: &str) -> Result<()> {
        run_nft(&self.config, script)
    }
}

/// Runs one script through `nft -f -`, which takes all of it or nothing.
fn run_nft(config: &FirewallConfig, script: &str) -> Result<()> {
    let mut child = detect::command(&config.nft)
        .args(["-f", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| nft_missing(config, &e))?;
    // If nft ends before it read everything, its status tells why.
    let written = child
        .stdin
        .take()
        .map_or(Ok(()), |mut i| i.write_all(script.as_bytes()));
    let out = child.wait_with_output()?;
    if !out.status.success() {
        let why = String::from_utf8_lossy(&out.stderr);
        let why = why.lines().next().unwrap_or("it gave no reason");
        return Err(FirewallError::Nft(why.chars().take(200).collect()));
    }
    Ok(written?)
}

fn nft_missing(config: &FirewallConfig, e: &std::io::Error) -> FirewallError {
    FirewallError::Nft(format!("cannot run {}: {e}", config.nft.display()))
}

fn running(trial: &Option<Pending>, id: u64) -> Result<&Pending> {
    trial
        .as_ref()
        .filter(|t| t.id == id && Instant::now() < t.until)
        .ok_or_else(|| {
            FirewallError::Conflict(
                "that change is no longer waiting; the earlier rules are back".into(),
            )
        })
}

/// Whole seconds, rounded up, so a running trial never shows zero.
fn seconds_left(until: Instant) -> u32 {
    let left = until.saturating_duration_since(Instant::now());
    u32::try_from(left.as_millis().div_ceil(1000)).unwrap_or(u32::MAX)
}

/// The time in milliseconds: a page left open from an earlier trial, even
/// one before a restart, cannot confirm this one.
fn trial_id() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .ok()
        .and_then(|d| u64::try_from(d.as_millis()).ok())
        .unwrap_or(1)
}

fn log(message: &str) {
    eprintln!("keelhost-helper: {message}");
}
