//! Security regression tests for `firewall.*` (ADR-0022). The kernel, sshd
//! and systemd are stand-ins here; `firewall_network` sends real packets
//! through the same rules.

// Test-only crate: panicking on unexpected values is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::time::Duration;

use keelhost_helper::firewall::Firewall;
use keelhost_helper::firewall::command::FirewallCommand;
use keelhost_tests::{FirewallEnv, Harness, fake_firewall};
use kh_protocol::{
    AllowRule, ApplyFirewall, BlockRule, ErrorCode, FirewallRules, IpNet, Operation, Outcome,
    PortRange, Request, RuleNote, Transport, TrialRef,
};

const LONG: Duration = Duration::from_secs(60);

fn open(first: u16, last: u16, from: &[&str]) -> AllowRule {
    AllowRule {
        transport: Transport::Tcp,
        ports: PortRange { first, last },
        from: from.iter().map(|n| IpNet::parse(n).unwrap()).collect(),
        note: RuleNote::default(),
    }
}

fn block(net: &str) -> BlockRule {
    BlockRule {
        net: IpNet::parse(net).unwrap(),
        note: RuleNote::default(),
    }
}

fn on(allow: Vec<AllowRule>, block: Vec<BlockRule>) -> FirewallRules {
    FirewallRules {
        enabled: true,
        allow,
        block,
    }
}

#[test]
fn a_helper_without_a_firewall_refuses_every_firewall_operation() {
    let h = Harness::start(None, vec![]);
    let trial = TrialRef { trial: 1 };
    for op in [
        Operation::FirewallStatus,
        Operation::FirewallApply(ApplyFirewall {
            base: 0,
            rules: FirewallRules::default(),
        }),
        Operation::FirewallConfirm(trial),
        Operation::FirewallRevert(trial),
    ] {
        let resp = h.call(&Request::new(1, op)).unwrap();
        assert!(matches!(
            resp.outcome,
            Outcome::Err {
                code: ErrorCode::Conflict,
                ..
            }
        ));
    }
}

#[test]
fn ssh_stays_open_whatever_the_panel_sends() {
    let env = FirewallEnv::start(LONG);
    std::fs::write(env.tools.join("sshd-T"), "port 2222\n").unwrap();
    let state = env
        .apply(on(
            vec![],
            vec![block("10.0.0.0/8"), block("2001:db8::/32")],
        ))
        .unwrap();
    assert_eq!(state.ssh_ports, vec![2222]);
    let table = env.table().unwrap();
    let ssh = table.find("tcp dport { 2222 } accept").unwrap();
    let blocked = table.find("@blocked4 drop").unwrap();
    assert!(ssh < blocked, "a blocked address must not lose SSH");
}

#[test]
fn unsafe_rules_never_reach_the_kernel() {
    let env = FirewallEnv::start(LONG);
    let mut twice = on(vec![open(8080, 8080, &[]), open(8080, 8080, &[])], vec![]);
    let mut cases = vec![
        // Nothing, backwards, and everything.
        on(vec![open(0, 0, &[])], vec![]),
        on(vec![open(9000, 8000, &[])], vec![]),
        on(vec![open(1, 65535, &[])], vec![]),
        // The panel, Caddy's admin API, the Docker API, app ports; also
        // when hidden in a range or limited to one address.
        on(vec![open(8470, 8470, &[])], vec![]),
        on(vec![open(8470, 8470, &["203.0.113.7"])], vec![]),
        on(vec![open(8471, 8471, &[])], vec![]),
        on(vec![open(2000, 2100, &[])], vec![]),
        on(vec![open(2375, 2375, &["203.0.113.7"])], vec![]),
        on(vec![open(20001, 20001, &[])], vec![]),
        on(vec![open(19000, 40000, &[])], vec![]),
        // Databases for everyone, or for half the internet.
        on(vec![open(5432, 5432, &[])], vec![]),
        on(vec![open(6000, 7000, &[])], vec![]),
        on(vec![open(5432, 5432, &["0.0.0.0/0"])], vec![]),
        on(
            vec![open(5432, 5432, &["0.0.0.0/1", "128.0.0.0/1"])],
            vec![],
        ),
        on(vec![open(5432, 5432, &["::/0"])], vec![]),
        // Blocks that would hit everyone or the server itself.
        on(vec![], vec![block("0.0.0.0/0")]),
        on(vec![], vec![block("::/0")]),
        on(vec![], vec![block("127.0.0.0/8")]),
        on(vec![], vec![block("::1")]),
        on(vec![], vec![block("fe80::/64")]),
        on(vec![], vec![block("224.0.0.0/8")]),
        on(vec![], vec![block("203.0.113.7"), block("203.0.113.7/32")]),
        on(
            vec![open(8080, 8080, &["203.0.113.7"; AllowRule::MAX_FROM + 1])],
            vec![],
        ),
        twice.clone(),
    ];
    // Rules are checked while the firewall is off, too.
    twice.enabled = false;
    cases.push(twice);
    cases.push(on(
        (0..=FirewallRules::MAX_ALLOW as u16)
            .map(|i| open(10_000 + i, 10_000 + i, &[]))
            .collect(),
        vec![],
    ));
    for rules in cases {
        let (code, _) = env.apply(rules.clone()).unwrap_err();
        assert_eq!(code, ErrorCode::InvariantViolation, "{rules:?}");
    }
    assert_eq!(env.table(), None);
    assert!(!env.tools.join("nft-log").exists(), "nft never ran");
}

#[test]
fn a_database_port_opens_for_named_addresses() {
    let env = FirewallEnv::start(LONG);
    env.apply(on(vec![open(5432, 5432, &["203.0.113.0/24"])], vec![]))
        .unwrap();
    assert!(
        env.table()
            .unwrap()
            .contains("ip saddr { 203.0.113.0/24 } tcp dport 5432 accept")
    );
}

#[test]
fn an_unconfirmed_change_undoes_itself() {
    let env = FirewallEnv::start(Duration::from_millis(400));
    let state = env.apply(on(vec![], vec![])).unwrap();
    assert!(state.rules.enabled && state.loaded);
    assert_eq!(state.revision, 0, "nothing is saved yet");
    let trial = state.trial.unwrap().trial;
    env.eventually("the table is gone", |e| e.table().is_none());
    let state = env.status();
    assert!(!state.rules.enabled && state.trial.is_none());
    // Too late to keep it.
    let (code, _) = env
        .call(Operation::FirewallConfirm(TrialRef { trial }))
        .unwrap_err();
    assert_eq!(code, ErrorCode::Conflict);
    assert_eq!(env.table(), None);
}

#[test]
fn an_unconfirmed_edit_brings_back_the_rules_before_it() {
    let env = FirewallEnv::start(Duration::from_millis(400));
    env.save(on(vec![open(8080, 8080, &[])], vec![]));
    let before = env.table().unwrap();
    env.apply(on(vec![], vec![block("198.51.100.7")])).unwrap();
    assert_ne!(env.table().unwrap(), before);
    env.eventually("the earlier rules are back", |e| {
        e.table().as_deref() == Some(&before)
    });
    assert_eq!(env.status().revision, 1);
}

#[test]
fn only_the_running_trial_can_be_kept_or_undone() {
    let env = FirewallEnv::start(LONG);
    let trial = env.apply(on(vec![], vec![])).unwrap().trial.unwrap().trial;
    for op in [
        Operation::FirewallConfirm(TrialRef { trial: trial - 1 }),
        Operation::FirewallRevert(TrialRef { trial: 0 }),
        // One change at a time.
        Operation::FirewallApply(ApplyFirewall {
            base: 0,
            rules: FirewallRules::default(),
        }),
    ] {
        assert_eq!(env.call(op).unwrap_err().0, ErrorCode::Conflict);
    }
    let state = env
        .call(Operation::FirewallRevert(TrialRef { trial }))
        .unwrap();
    assert!(!state.rules.enabled && state.trial.is_none());
    assert_eq!(env.table(), None);
}

#[test]
fn an_edit_of_outdated_rules_is_refused() {
    let env = FirewallEnv::start(LONG);
    env.save(on(vec![open(8080, 8080, &[])], vec![]));
    let stale = Operation::FirewallApply(ApplyFirewall {
        base: 0,
        rules: on(vec![], vec![]),
    });
    assert_eq!(env.call(stale).unwrap_err().0, ErrorCode::Conflict);
    assert_eq!(env.status().rules.allow.len(), 1);
}

#[test]
fn it_does_not_turn_on_when_the_ssh_port_is_unknown() {
    let env = FirewallEnv::start(LONG);
    std::fs::remove_file(env.tools.join("sshd-T")).unwrap();
    let (code, message) = env.apply(on(vec![], vec![])).unwrap_err();
    assert_eq!(code, ErrorCode::Conflict);
    assert!(message.contains("lock you out"), "{message}");
    assert_eq!(env.table(), None);
    // systemd's socket for sshd is enough (Ubuntu 24.04 before a login).
    std::fs::write(
        env.tools.join("ssh-socket"),
        "ActiveState=active\nListen=[::]:22 (Stream)\n",
    )
    .unwrap();
    assert_eq!(env.apply(on(vec![], vec![])).unwrap().ssh_ports, vec![22]);
}

#[test]
fn refused_rules_leave_the_old_ones_and_start_no_trial() {
    let env = FirewallEnv::start(LONG);
    env.save(on(vec![], vec![]));
    let before = env.table();
    std::fs::write(env.tools.join("nft-refuses"), "Error: no\nmore\n").unwrap();
    let (code, message) = env
        .apply(on(vec![open(8080, 8080, &[])], vec![]))
        .unwrap_err();
    assert_eq!(code, ErrorCode::Upstream);
    assert_eq!(message, "nftables: Error: no");
    assert_eq!(env.table(), before);
    assert!(env.status().trial.is_none());
}

#[test]
fn the_firewall_follows_sshd_to_another_port() {
    let env = FirewallEnv::start(LONG);
    env.save(on(vec![], vec![]));
    std::fs::write(env.tools.join("sshd-T"), "port 2222\n").unwrap();
    env.eventually("the new port is open", |e| {
        e.table().unwrap().contains("tcp dport { 2222 } accept")
    });
    assert!(!env.table().unwrap().contains("22,"), "the old port closes");
    // When sshd stops answering, the last known port stays open.
    std::fs::remove_file(env.tools.join("sshd-T")).unwrap();
    std::thread::sleep(Duration::from_millis(200));
    assert!(env.table().unwrap().contains("tcp dport { 2222 } accept"));
    assert_eq!(env.status().ssh_ports, vec![2222]);
}

#[cfg(target_endian = "little")]
#[test]
fn the_old_ssh_port_stays_open_while_it_is_in_use() {
    let env = FirewallEnv::start(LONG);
    env.save(on(vec![], vec![]));
    let tcp = env.tools.join("proc-net/tcp");
    // sshd_config names a new port, but sshd was not restarted yet: it
    // still listens on 22 (0x16), then only has a session there.
    for line in [
        "   0: 00000000:0016 00000000:0000 0A 0:0\n",
        "   0: 0A00000A:0016 077100CB:C350 01 0:0\n",
    ] {
        std::fs::write(&tcp, format!("head\n{line}")).unwrap();
        std::fs::write(env.tools.join("sshd-T"), "port 2222\n").unwrap();
        env.eventually("both ports are open", |e| {
            e.table().unwrap().contains("tcp dport { 22, 2222 } accept")
        });
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(env.status().ssh_ports, vec![22, 2222]);
    }
    std::fs::write(&tcp, "head\n").unwrap();
    env.eventually("the old port closes", |e| {
        e.table().unwrap().contains("tcp dport { 2222 } accept")
    });
}

#[test]
fn flushed_rules_come_back() {
    let env = FirewallEnv::start(LONG);
    env.save(on(vec![], vec![]));
    let before = env.table();
    std::fs::remove_file(env.tools.join("table")).unwrap();
    env.eventually("the rules are loaded again", |e| e.table() == before);
    assert!(env.status().loaded);
}

#[test]
fn a_restarted_helper_forgets_an_unconfirmed_change() {
    let env = FirewallEnv::start(LONG);
    env.save(on(vec![], vec![]));
    let saved = env.table();
    env.apply(on(vec![open(8080, 8080, &[])], vec![])).unwrap();
    assert_ne!(env.table(), saved);
    // A second helper process starts from what is on disk, as after a
    // crash or a reboot.
    let next = Firewall::new(env.config.clone());
    next.check().unwrap();
    assert_eq!(env.table(), saved);
    assert!(next.status().unwrap().trial.is_none());
}

#[test]
fn saved_rules_are_for_root_only() {
    use std::os::unix::fs::PermissionsExt;
    let env = FirewallEnv::start(LONG);
    env.save(on(vec![], vec![]));
    for (path, mode) in [("rules", 0o700), ("rules/rules.json", 0o600)] {
        let meta = std::fs::metadata(env.tools.join(path)).unwrap();
        assert_eq!(meta.permissions().mode() & 0o777, mode, "{path}");
    }
}

// The commands behind `keel firewall`, without a running helper.

fn console() -> (tempfile::TempDir, Firewall) {
    let dir = tempfile::tempdir().unwrap();
    let config = fake_firewall(dir.path().join("tools"));
    (dir, Firewall::new(config))
}

#[cfg(target_endian = "little")]
#[test]
fn turning_on_from_the_console_needs_a_live_ssh_login() {
    let (dir, firewall) = console();
    let table = dir.path().join("tools/table");
    let refused = firewall.run(FirewallCommand::On).unwrap_err().to_string();
    assert!(refused.contains("nobody is logged in"), "{refused}");
    assert!(!table.exists());
    // 203.0.113.7 is connected to port 22.
    std::fs::write(
        dir.path().join("tools/proc-net/tcp"),
        "head\n   0: 0A00000A:0016 077100CB:C350 01 0:0\n",
    )
    .unwrap();
    let said = firewall.run(FirewallCommand::On).unwrap();
    assert!(said.starts_with("Firewall: on\nSSH port: 22\n"), "{said}");
    assert!(table.exists());
}

#[test]
fn turning_off_works_when_nothing_else_does() {
    let env = FirewallEnv::start(LONG);
    env.save(on(vec![open(8080, 8080, &[])], vec![]));
    // No sshd, no systemd, damaged rules.
    std::fs::remove_file(env.tools.join("sshd-T")).unwrap();
    let console = Firewall::new(env.config.clone());
    console.run(FirewallCommand::Off).unwrap();
    assert_eq!(env.table(), None);
    // The running helper agrees, and the rules are kept for later.
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(env.table(), None);
    let state = env.status();
    assert!(!state.rules.enabled);
    assert_eq!(state.rules.allow.len(), 1);

    std::fs::write(env.tools.join("rules/rules.json"), "{").unwrap();
    console.run(FirewallCommand::Off).unwrap();
    assert_eq!(env.status().rules, FirewallRules::default());
}
