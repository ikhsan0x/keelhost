//! A helper whose firewall talks to stand-ins for nft, sshd, systemctl and
//! journalctl.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use keelhost_helper::firewall::FirewallConfig;
use kh_protocol::{
    ApplyFirewall, ErrorCode, FirewallRules, FirewallState, OkDetail, Operation, Outcome, Request,
    SshGuardState, TrialRef,
};

use crate::Harness;

#[derive(Debug)]
pub struct FirewallEnv {
    pub h: Harness,
    /// Holds the stand-ins and their files, see `fake-firewall.sh`.
    pub tools: PathBuf,
    pub config: FirewallConfig,
}

/// A firewall config whose tools are links to `fake-firewall.sh` in `tools`.
pub fn fake_firewall(tools: PathBuf) -> FirewallConfig {
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/support/fake-firewall.sh");
    std::fs::create_dir_all(tools.join("proc-net")).unwrap();
    for name in ["nft", "sshd", "systemctl", "journalctl"] {
        std::os::unix::fs::symlink(script, tools.join(name)).unwrap();
    }
    std::fs::write(tools.join("sshd-T"), "port 22\nlistenaddress [::]:22\n").unwrap();
    FirewallConfig {
        nft: tools.join("nft"),
        sshd: tools.join("sshd"),
        systemctl: tools.join("systemctl"),
        journalctl: tools.join("journalctl"),
        proc_net: tools.join("proc-net"),
        ufw_conf: tools.join("ufw.conf"),
        ..FirewallConfig::new(tools.join("rules"))
    }
}

/// Adds messages of sshd, `ago` seconds old, to `file`: `journal` or
/// `accepted` (see `fake-firewall.sh`).
pub fn sshd_says(tools: &Path, file: &str, ago: u64, messages: &[String]) {
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
    let at = u64::try_from(now.unwrap().as_micros()).unwrap() - ago * 1_000_000;
    let entries: String = (at..)
        .zip(messages)
        .map(|(at, m)| {
            let entry = serde_json::json!({
                "__REALTIME_TIMESTAMP": at.to_string(),
                "MESSAGE": m,
            });
            format!("{entry}\n")
        })
        .collect();
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(tools.join(file))
        .unwrap();
    file.write_all(entries.as_bytes()).unwrap();
}

/// `n` wrong passwords for root, each on a connection of its own.
pub fn wrong_passwords(from: &str, n: u16) -> Vec<String> {
    (0..n)
        .map(|i| {
            let port = 4000 + i;
            format!("Failed password for root from {from} port {port} ssh2")
        })
        .collect()
}

impl FirewallEnv {
    pub fn start(trial: Duration) -> Self {
        Self::start_with(trial, |_| {})
    }

    /// `prepare` gets the directory of the stand-ins before the helper runs.
    pub fn start_with(trial: Duration, prepare: impl FnOnce(&Path)) -> Self {
        let mut kept = None;
        let h = Harness::start_with(None, vec![], |c| {
            let tools = c.build_dir.parent().unwrap().join("tools");
            let config = FirewallConfig {
                trial,
                check_every: Duration::from_millis(50),
                ..fake_firewall(tools.clone())
            };
            prepare(&tools);
            c.firewall = Some(config.clone());
            kept = Some((tools, config));
        });
        let (tools, config) = kept.unwrap();
        FirewallEnv { h, tools, config }
    }

    pub fn call(&self, op: Operation) -> Result<FirewallState, (ErrorCode, String)> {
        match self.h.call(&Request::new(1, op)).unwrap().outcome {
            Outcome::Ok(OkDetail::Firewall { state }) => Ok(*state),
            Outcome::Ok(other) => panic!("not a firewall answer: {other:?}"),
            Outcome::Err { code, message } => Err((code, message)),
        }
    }

    pub fn status(&self) -> FirewallState {
        self.call(Operation::FirewallStatus).unwrap()
    }

    pub fn apply(&self, rules: FirewallRules) -> Result<FirewallState, (ErrorCode, String)> {
        let base = self.status().revision;
        self.call(Operation::FirewallApply(ApplyFirewall { base, rules }))
    }

    /// Applies and confirms.
    pub fn save(&self, rules: FirewallRules) -> FirewallState {
        let trial = self.apply(rules).unwrap().trial.unwrap().trial;
        self.call(Operation::FirewallConfirm(TrialRef { trial }))
            .unwrap()
    }

    /// The nftables script in the pretend kernel.
    pub fn table(&self) -> Option<String> {
        std::fs::read_to_string(self.tools.join("table")).ok()
    }

    /// Asks the SSH guard.
    pub fn guard(&self, op: Operation) -> Result<SshGuardState, (ErrorCode, String)> {
        match self.h.call(&Request::new(1, op)).unwrap().outcome {
            Outcome::Ok(OkDetail::SshGuard { state }) => Ok(state),
            Outcome::Ok(other) => panic!("not an SSH guard answer: {other:?}"),
            Outcome::Err { code, message } => Err((code, message)),
        }
    }

    /// Waits until `done`, at most a few seconds.
    pub fn eventually(&self, what: &str, done: impl Fn(&Self) -> bool) {
        let end = Instant::now() + Duration::from_secs(5);
        while !done(self) {
            assert!(Instant::now() < end, "still not: {what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}
