//! Security regression tests for the SSH guard (`ssh_guard.*`, ADR-0028):
//! who gets blocked, and above all who does not. nft and journalctl are
//! stand-ins; `firewall_network` blocks real packets.

// Test-only crate: panicking on unexpected values is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::time::Duration;

use keelhost_helper::firewall::Firewall;
use keelhost_helper::firewall::command::FirewallCommand;
use keelhost_tests::{FirewallEnv, sshd_says as log, wrong_passwords};
use kh_protocol::{ErrorCode, IpNet, Operation, ReleaseSsh, SetSshGuard, SshGuardState};

const TRIAL: Duration = Duration::from_secs(60);
const ATTACKER: &str = "203.0.113.9";
const OWNER: &str = "192.0.2.10";

/// A helper with journal files that exist from the start.
fn start(accepted: &[String]) -> FirewallEnv {
    let env = FirewallEnv::start_with(TRIAL, |tools| {
        log(tools, "accepted", 86_400, accepted);
        log(tools, "journal", 0, &[]);
    });
    env.eventually("reading the journal", |e| status(e).watching);
    env
}

fn status(env: &FirewallEnv) -> SshGuardState {
    env.guard(Operation::SshGuardStatus).unwrap()
}

fn blocked(env: &FirewallEnv) -> Vec<String> {
    let state = status(env);
    state.blocked.iter().map(|b| b.net.to_string()).collect()
}

fn release(net: &str) -> Operation {
    Operation::SshGuardRelease(ReleaseSsh {
        net: IpNet::parse(net).unwrap(),
    })
}

/// Another address gets blocked, so everything logged before was read.
fn wait_for_marker(env: &FirewallEnv, marker: &str) {
    log(&env.tools, "journal", 0, &wrong_passwords(marker, 10));
    env.eventually("blocking the marker", |e| {
        blocked(e).contains(&marker.to_owned())
    });
}

#[test]
fn an_address_that_guesses_is_blocked_and_the_rest_is_not() {
    let env = start(&[]);
    let friend = "198.51.100.20";
    log(&env.tools, "journal", 1, &wrong_passwords(friend, 9));
    log(&env.tools, "journal", 1, &wrong_passwords(ATTACKER, 10));
    env.eventually("blocking", |e| !blocked(e).is_empty());
    let state = status(&env);
    assert_eq!(blocked(&env), [ATTACKER]);
    assert_eq!((state.total, state.blocked[0].seconds_left), (1, 3600));
    // The rule only stops new connections to the SSH port.
    let rules = std::fs::read_to_string(env.tools.join("ssh-rules")).unwrap();
    assert!(rules.contains("tcp dport { 22 } ct state new ip saddr @ban4 counter drop"));
    assert!(rules.contains("policy accept;"));
    assert!(!rules.contains(ATTACKER));
}

#[test]
fn the_owner_is_never_blocked() {
    let env = start(&[format!(
        "Accepted publickey for kevin from {OWNER} port 50000 ssh2: ED25519 SHA256:x"
    )]);
    log(&env.tools, "journal", 1, &wrong_passwords(OWNER, 60));
    // A login that worked a moment ago counts as well.
    let phone = "198.51.100.77";
    log(&env.tools, "journal", 1, &wrong_passwords(phone, 9));
    let ok = format!("Accepted password for kevin from {phone} port 1 ssh2");
    log(&env.tools, "journal", 1, &[ok]);
    log(&env.tools, "journal", 1, &wrong_passwords(phone, 60));
    wait_for_marker(&env, ATTACKER);
    assert_eq!(blocked(&env), [ATTACKER]);
}

#[test]
fn a_user_name_cannot_get_someone_else_blocked() {
    let env = start(&[]);
    let names: Vec<String> = (0..20)
        .map(|i| {
            format!(
                "Failed password for invalid user x from {OWNER} port 22 ssh2 from {ATTACKER} port {} ssh2",
                4000 + i
            )
        })
        .collect();
    log(&env.tools, "journal", 1, &names);
    env.eventually("blocking", |e| !blocked(e).is_empty());
    wait_for_marker(&env, "198.51.100.1");
    assert!(!blocked(&env).contains(&OWNER.to_owned()));
}

#[test]
fn old_failures_do_not_block_after_a_restart_of_the_helper() {
    let env = start(&[]);
    // journalctl may return more than was asked for; the time decides.
    log(&env.tools, "journal", 3600, &wrong_passwords(OWNER, 9));
    log(&env.tools, "journal", 1, &wrong_passwords(OWNER, 1));
    wait_for_marker(&env, ATTACKER);
    assert_eq!(blocked(&env), [ATTACKER]);
}

#[test]
fn off_means_no_rules_and_nobody_blocked() {
    let env = start(&[]);
    wait_for_marker(&env, ATTACKER);
    let set = |enabled| Operation::SshGuardSet(SetSshGuard { enabled });
    let state = env.guard(set(false)).unwrap();
    assert_eq!(
        (state.enabled, state.watching, state.total),
        (false, false, 0)
    );
    log(
        &env.tools,
        "journal",
        0,
        &wrong_passwords("198.51.100.1", 30),
    );
    std::thread::sleep(Duration::from_millis(300));
    assert!(!env.tools.join("ssh-rules").exists());
    let state = env.guard(set(true)).unwrap();
    assert!(state.enabled && state.blocked.is_empty());
    assert!(env.tools.join("ssh-rules").exists());
}

#[test]
fn a_block_can_be_lifted_one_at_a_time() {
    let env = start(&[]);
    wait_for_marker(&env, ATTACKER);
    wait_for_marker(&env, "198.51.100.1");
    let (code, why) = env.guard(release("203.0.113.0/24")).unwrap_err();
    assert_eq!(code, ErrorCode::InvariantViolation, "{why}");
    env.guard(release(ATTACKER)).unwrap();
    assert_eq!(blocked(&env), ["198.51.100.1"]);
    // Lifting what is not there is no error.
    env.guard(release(ATTACKER)).unwrap();
    // The same without the panel.
    let cli = Firewall::new(env.config.clone());
    let command = FirewallCommand::unblock("198.51.100.1").unwrap();
    assert!(cli.run(command).unwrap().contains("198.51.100.1"));
    assert!(blocked(&env).is_empty());
    assert!(FirewallCommand::unblock("0.0.0.0/0").is_err());
    let text = cli.run(FirewallCommand::Status).unwrap();
    assert!(
        text.contains("Blocked after failed SSH logins: 0"),
        "{text}"
    );
}

#[test]
fn the_rules_follow_ssh_to_another_port_and_come_back_when_flushed() {
    let env = start(&[]);
    wait_for_marker(&env, ATTACKER);
    std::fs::write(env.tools.join("sshd-T"), "port 2222\n").unwrap();
    let rules =
        |e: &FirewallEnv| std::fs::read_to_string(e.tools.join("ssh-rules")).unwrap_or_default();
    env.eventually("following sshd", |e| rules(e).contains("{ 2222 }"));
    assert_eq!(blocked(&env), [ATTACKER], "the list must survive");
    std::fs::remove_file(env.tools.join("ssh-rules")).unwrap();
    env.eventually("loading again", |e| rules(e).contains("{ 2222 }"));
}

#[test]
fn a_journal_that_cannot_be_read_is_reported() {
    let env = FirewallEnv::start(TRIAL);
    // No journal file: the stand-in for journalctl fails at once.
    env.eventually("saying so", |e| {
        let state = status(e);
        state.enabled && !state.watching
    });
}
