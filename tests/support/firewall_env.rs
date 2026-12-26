//! A helper whose firewall talks to stand-ins for nft, sshd and systemctl.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use keelhost_helper::firewall::FirewallConfig;
use kh_protocol::{
    ApplyFirewall, ErrorCode, FirewallRules, FirewallState, OkDetail, Operation, Outcome, Request,
    TrialRef,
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
    for name in ["nft", "sshd", "systemctl"] {
        std::os::unix::fs::symlink(script, tools.join(name)).unwrap();
    }
    std::fs::write(tools.join("sshd-T"), "port 22\nlistenaddress [::]:22\n").unwrap();
    FirewallConfig {
        nft: tools.join("nft"),
        sshd: tools.join("sshd"),
        systemctl: tools.join("systemctl"),
        proc_net: tools.join("proc-net"),
        ufw_conf: tools.join("ufw.conf"),
        ..FirewallConfig::new(tools.join("rules"))
    }
}

impl FirewallEnv {
    pub fn start(trial: Duration) -> Self {
        let mut kept = None;
        let h = Harness::start_with(None, vec![], |c| {
            let tools = c.build_dir.parent().unwrap().join("tools");
            let config = FirewallConfig {
                trial,
                check_every: Duration::from_millis(50),
                ..fake_firewall(tools.clone())
            };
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

    /// Waits until `done`, at most a few seconds.
    pub fn eventually(&self, what: &str, done: impl Fn(&Self) -> bool) {
        let end = Instant::now() + Duration::from_secs(5);
        while !done(self) {
            assert!(Instant::now() < end, "still not: {what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}
