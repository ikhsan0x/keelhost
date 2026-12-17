//! Security regression tests for keelhost-helper. Every helper or
//! kh-protocol security fix adds a case here (see CLAUDE.md).

// Test-only crate: panicking on unexpected values is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use keelhost_tests::{Harness, current_uid};
use kh_protocol::{
    AppName, ApplyRoute, ErrorCode, Hostname, Operation, Outcome, Request, Upstream,
};
use serde_json::json;

fn apply(app: &str, hosts: &[&str], upstream: Upstream) -> Request {
    Request::new(
        9,
        Operation::CaddyApplyRoute(ApplyRoute {
            app: AppName::parse(app).unwrap(),
            hosts: hosts.iter().map(|h| Hostname::parse(h).unwrap()).collect(),
            upstream,
        }),
    )
}

fn err_code(resp: &kh_protocol::Response) -> ErrorCode {
    match &resp.outcome {
        Outcome::Err { code, .. } => *code,
        other => panic!("expected an error, got {other:?}"),
    }
}

#[test]
fn unauthorized_peer_gets_no_answer_and_caddy_is_untouched() {
    let h = Harness::start(Some(vec![current_uid().wrapping_add(1)]), vec![]);
    let resp = h.call(&apply(
        "blog",
        &["blog.example.com"],
        Upstream::Loopback { port: 3000 },
    ));
    assert!(
        resp.is_none(),
        "helper must not answer an unauthorized peer"
    );
    assert!(h.caddy.requests().is_empty());
}

#[test]
fn empty_allowlist_allows_nobody() {
    let h = Harness::start(Some(vec![]), vec![]);
    assert!(h.call(&Request::new(1, Operation::Ping)).is_none());
}

#[test]
fn helper_socket_is_not_world_accessible() {
    use std::os::unix::fs::PermissionsExt;
    let h = Harness::start(None, vec![]);
    let mode = std::fs::metadata(&h.helper_socket)
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(
        mode & 0o007,
        0,
        "socket mode {mode:o} gives access to others"
    );
}

#[test]
fn invariant_violations_never_reach_caddy() {
    let h = Harness::start(None, vec![]);
    for req in [
        apply(
            "keelhost",
            &["a.example.com"],
            Upstream::Loopback { port: 3000 },
        ),
        apply(
            "blog",
            &["a.example.com"],
            Upstream::Loopback { port: 2019 },
        ),
        apply("blog", &["a.example.com"], Upstream::Loopback { port: 22 }),
        apply(
            "blog",
            &["*.example.com"],
            Upstream::Loopback { port: 3000 },
        ),
        apply("blog", &[], Upstream::Loopback { port: 3000 }),
    ] {
        let resp = h.call(&req).unwrap();
        assert_eq!(err_code(&resp), ErrorCode::InvariantViolation, "{req:?}");
    }
    assert!(h.caddy.requests().is_empty());
}

#[test]
fn cannot_steal_a_host_from_another_route() {
    let other = json!({
        "@id": "kh-route-shop",
        "match": [{"host": ["shop.example.com"]}],
        "handle": [{"handler": "reverse_proxy", "upstreams": [{"dial": "kh-app-shop:80"}]}],
        "terminal": true
    });
    let h = Harness::start(None, vec![other.clone()]);
    let resp = h
        .call(&apply(
            "blog",
            &["shop.example.com"],
            Upstream::Loopback { port: 3000 },
        ))
        .unwrap();
    assert_eq!(err_code(&resp), ErrorCode::Conflict);
    assert_eq!(h.caddy.routes(), vec![other]);
}

#[test]
fn malformed_and_foreign_requests_are_rejected() {
    let h = Harness::start(None, vec![]);
    let frame = |body: &str| {
        let mut f = (body.len() as u32).to_be_bytes().to_vec();
        f.extend_from_slice(body.as_bytes());
        f
    };
    let cases = [
        (frame("not json"), ErrorCode::Malformed),
        (
            frame(r#"{"version":1,"id":1,"op":{"name":"shell.exec","args":{"cmd":"id"}}}"#),
            ErrorCode::Malformed,
        ),
        (
            frame(r#"{"version":9,"id":1,"op":{"name":"helper.ping"}}"#),
            ErrorCode::UnsupportedVersion,
        ),
        (
            frame(
                r#"{"version":1,"id":1,"op":{"name":"caddy.apply_route","args":{"app":"blog","hosts":["blog.example.com"],"upstream":{"kind":"loopback","port":3000,"host":"0.0.0.0"}}}}"#,
            ),
            ErrorCode::Malformed,
        ),
        // Oversized length prefix: rejected before any allocation.
        (u32::MAX.to_be_bytes().to_vec(), ErrorCode::Malformed),
    ];
    for (bytes, code) in cases {
        let resp = h.call_raw(&bytes).unwrap();
        assert_eq!(err_code(&resp), code);
    }
    assert!(h.caddy.requests().is_empty());
}
