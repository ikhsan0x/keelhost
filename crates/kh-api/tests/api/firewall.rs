//! The firewall routes against a stand-in for the helper. What the real
//! helper does with the rules is tested in `tests/security/helper_firewall.rs`.

use std::sync::Mutex;

use kh_deploy::HelperError;
use kh_protocol::{
    ErrorCode, FirewallRules, FirewallState, IpNet, Listening, OkDetail, Operation, SshBlock,
    SshGuardState, Transport, Trial,
};

use super::*;

const TRIAL: u64 = 1_800_000_000_123;

/// Rules in use and rules saved, without any timing.
pub(super) struct FakeFirewall {
    state: Mutex<FirewallState>,
    saved: Mutex<FirewallRules>,
    guard: Mutex<SshGuardState>,
}

impl FakeFirewall {
    pub(super) fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(FirewallState {
                revision: 4,
                rules: FirewallRules::default(),
                trial: None,
                loaded: true,
                ssh_ports: vec![22],
                listening: vec![Listening {
                    transport: Transport::Tcp,
                    port: 5432,
                }],
                ufw: false,
            }),
            saved: Mutex::default(),
            guard: Mutex::new(SshGuardState {
                enabled: true,
                watching: true,
                blocked: vec![SshBlock {
                    net: IpNet::parse("2001:db8:0:1::/64").unwrap(),
                    seconds_left: 3500,
                }],
                total: 1,
            }),
        })
    }
}

impl FakeFirewall {
    fn guard(&self, op: &Operation) -> OkDetail {
        let mut state = self.guard.lock().unwrap();
        match op {
            Operation::SshGuardStatus => {}
            Operation::SshGuardSet(s) => state.enabled = s.enabled,
            Operation::SshGuardRelease(r) => state.blocked.retain(|b| !b.net.contains(&r.net)),
            other => panic!("the firewall page asked for {other:?}"),
        }
        OkDetail::SshGuard {
            state: state.clone(),
        }
    }
}

fn refused(code: ErrorCode, message: &str) -> HelperError {
    HelperError::Refused {
        op: "firewall",
        code,
        message: message.into(),
    }
}

impl kh_deploy::Helper for FakeFirewall {
    async fn call(&self, op: Operation) -> Result<OkDetail, HelperError> {
        let mut state = self.state.lock().unwrap();
        let mut saved = self.saved.lock().unwrap();
        match op {
            Operation::FirewallStatus => {}
            Operation::FirewallApply(a) if a.base != state.revision => {
                return Err(refused(ErrorCode::Conflict, "changed in the meantime"));
            }
            Operation::FirewallApply(a) if a.rules.allow.iter().any(|r| r.ports.first == 8470) => {
                let why = "port 8470 is the Keelhost panel and stays closed";
                return Err(refused(ErrorCode::InvariantViolation, why));
            }
            Operation::FirewallApply(a) => {
                state.rules = a.rules;
                state.trial = Some(Trial {
                    trial: TRIAL,
                    seconds_left: 120,
                });
            }
            Operation::FirewallConfirm(t) | Operation::FirewallRevert(t)
                if state.trial.is_none_or(|running| running.trial != t.trial) =>
            {
                return Err(refused(ErrorCode::Conflict, "no longer waiting"));
            }
            Operation::FirewallConfirm(_) => {
                *saved = state.rules.clone();
                state.revision += 1;
                state.trial = None;
            }
            Operation::FirewallRevert(_) => {
                state.rules = saved.clone();
                state.trial = None;
            }
            guard => return Ok(self.guard(&guard)),
        }
        Ok(OkDetail::Firewall {
            state: Box::new(state.clone()),
        })
    }
}

fn change(base: u64, allow: Value) -> Option<Value> {
    Some(json!({"base": base, "settings": {
        "enabled": true, "allow": allow,
        "block": [{"address": " 198.51.100.9/24 ", "note": "scanner"}],
    }}))
}

fn port(first: u16) -> Value {
    json!({"transport": "tcp", "first": first, "last": first, "from": ["203.0.113.7"], "note": ""})
}

#[tokio::test]
async fn a_change_is_tried_then_kept_or_undone() {
    let mut h = Harness::new("http://127.0.0.1:9");
    h.setup().await;
    let r = h.call("GET", "/api/firewall", None).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.body["settings"]["enabled"], false);
    assert_eq!(r.body["web_ports"], json!([80, 443]));
    assert_eq!(r.body["listening"][0]["port"], 5432);

    let body = change(4, json!([port(5432)]));
    let r = h.call("PUT", "/api/firewall", body).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(r.body["trial"]["trial"], TRIAL);
    assert_eq!(r.body["revision"], 4);
    // Networks come back in their normal form.
    assert_eq!(r.body["settings"]["block"][0]["address"], "198.51.100.0/24");

    let wrong = Some(json!({"trial": TRIAL - 1}));
    let r = h.call("POST", "/api/firewall/confirm", wrong).await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    // The step-up that started the change may run out before the answer.
    h.advance(400);
    let trial = Some(json!({"trial": TRIAL}));
    let r = h.call("POST", "/api/firewall/confirm", trial.clone()).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(r.body["revision"], 5);
    assert_eq!(r.body["trial"], Value::Null);

    let code = h.code();
    h.call("POST", "/api/auth/step-up", Some(json!({"code": code})))
        .await;
    h.call("PUT", "/api/firewall", change(5, json!([]))).await;
    let r = h.call("POST", "/api/firewall/revert", trial).await;
    assert_eq!(r.body["settings"]["allow"][0]["first"], 5432);

    let audit = h
        .call("GET", "/api/audit?action=firewall.&limit=10", None)
        .await;
    let events: Vec<(&str, &str)> = audit.body["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| (e["action"].as_str().unwrap(), e["detail"].as_str().unwrap()))
        .collect();
    assert_eq!(
        events,
        vec![
            ("firewall.revert", ""),
            ("firewall.apply", "close tcp 5432 for 203.0.113.7"),
            ("firewall.confirm", ""),
            (
                "firewall.apply",
                "turn on; open tcp 5432 for 203.0.113.7; block 198.51.100.0/24"
            ),
        ]
    );
}

#[tokio::test]
async fn changes_need_a_session_a_fresh_code_and_valid_rules() {
    let mut h = Harness::new("http://127.0.0.1:9");
    for (method, uri) in [
        ("GET", "/api/firewall"),
        ("PUT", "/api/firewall"),
        ("POST", "/api/firewall/confirm"),
        ("POST", "/api/firewall/revert"),
        ("GET", "/api/firewall/ssh"),
        ("PUT", "/api/firewall/ssh"),
        ("POST", "/api/firewall/ssh/unblock"),
    ] {
        let body = (method != "GET").then(|| json!({"trial": 1}));
        let r = h.call(method, uri, body).await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{method} {uri}");
    }
    h.setup().await;
    h.advance(400);
    let good = change(4, json!([port(8080)]));
    let r = h.call("PUT", "/api/firewall", good.clone()).await;
    assert_eq!(r.body["error"], "step_up_required");
    let code = h.code();
    h.call("POST", "/api/auth/step-up", Some(json!({"code": code})))
        .await;

    let mut bad_address = port(8080);
    bad_address["from"] = json!(["example.com"]);
    let mut bad_note = port(8080);
    bad_note["note"] = json!("two\nlines");
    for bad in [bad_address, bad_note] {
        let r = h
            .call("PUT", "/api/firewall", change(4, json!([bad])))
            .await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{:?}", r.body);
    }
    // The helper's own reason reaches the page.
    let r = h
        .call("PUT", "/api/firewall", change(4, json!([port(8470)])))
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        r.body["message"],
        "port 8470 is the Keelhost panel and stays closed"
    );
    let r = h
        .call("PUT", "/api/firewall", change(3, json!([port(8080)])))
        .await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    let r = h.call("PUT", "/api/firewall", good).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
}

#[tokio::test]
async fn ssh_blocks_can_be_seen_lifted_and_turned_off() {
    let mut h = Harness::new("http://127.0.0.1:9");
    h.setup().await;
    let r = h.call("GET", "/api/firewall/ssh", None).await;
    assert_eq!(r.status, StatusCode::OK);
    let entry = json!({"address": "2001:db8:0:1::/64", "seconds_left": 3500});
    assert_eq!(r.body["blocked"], json!([entry]));
    assert_eq!(r.body["watching"], true);

    // Both ways to weaken it need a fresh code.
    h.advance(400);
    let off = Some(json!({"enabled": false}));
    let one = Some(json!({"address": "2001:db8:0:1::7"}));
    let unblock = "/api/firewall/ssh/unblock";
    for (method, uri, body) in [
        ("PUT", "/api/firewall/ssh", off.clone()),
        ("POST", unblock, one.clone()),
    ] {
        let r = h.call(method, uri, body).await;
        assert_eq!(r.body["error"], "step_up_required", "{method} {uri}");
    }
    let code = h.code();
    h.call("POST", "/api/auth/step-up", Some(json!({"code": code})))
        .await;
    let name = Some(json!({"address": "example.com"}));
    let r = h.call("POST", unblock, name).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    // There is no way to ask for a block.
    let block = Some(json!({"enabled": true, "blocked": ["203.0.113.7"]}));
    let r = h.call("PUT", "/api/firewall/ssh", block).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);

    let r = h.call("POST", unblock, one).await;
    assert_eq!(r.body["blocked"], json!([]), "{:?}", r.body);
    let r = h.call("PUT", "/api/firewall/ssh", off).await;
    assert_eq!(r.body["enabled"], false);
    let audit = h.call("GET", "/api/audit?action=firewall.", None).await;
    let details: Vec<&str> = audit.body["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["detail"].as_str().unwrap())
        .collect();
    assert_eq!(details, vec!["turn off", "2001:db8:0:1::7"]);
}
