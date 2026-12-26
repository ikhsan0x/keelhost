//! Phase 0 spike: panel -> helper (Unix socket, SO_PEERCRED, kh-protocol)
//! -> Caddy admin API (Unix socket). Caddy is faked in-process; the runbook
//! docs/runbooks/spike-real-caddy.md covers the same flow against real Caddy.

// Test-only crate: panicking on unexpected values is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use keelhost_tests::Harness;
use kh_protocol::{
    AppName, ApplyRoute, Hostname, OkDetail, Operation, Outcome, Request, RouteChange, Upstream,
    WebProtection,
};
use serde_json::json;

fn apply(app: &str, hosts: &[&str], upstream: Upstream) -> Request {
    Request::new(
        42,
        Operation::CaddyApplyRoute(ApplyRoute {
            app: AppName::parse(app).unwrap(),
            hosts: hosts.iter().map(|h| Hostname::parse(h).unwrap()).collect(),
            upstream,
            // The plain route; what protection adds is tested below.
            protection: WebProtection {
                enabled: false,
                allow_from: vec![],
            },
        }),
    )
}

#[test]
fn ping() {
    let h = Harness::start(None, vec![]);
    let resp = h.call(&Request::new(1, Operation::Ping)).unwrap();
    assert_eq!(resp.id, 1);
    assert_eq!(resp.outcome, Outcome::Ok(OkDetail::Pong));
}

#[test]
fn creates_then_replaces_a_route() {
    let h = Harness::start(None, vec![]);

    let resp = h
        .call(&apply(
            "blog",
            &["blog.example.com"],
            Upstream::AppContainer { port: 8080 },
        ))
        .unwrap();
    assert_eq!(
        resp.outcome,
        Outcome::Ok(OkDetail::RouteApplied {
            route_id: "kh-route-blog".into(),
            change: RouteChange::Created
        })
    );
    assert_eq!(
        h.caddy.routes(),
        vec![json!({
            "@id": "kh-route-blog",
            "match": [{"host": ["blog.example.com"]}],
            "handle": [{"handler": "reverse_proxy", "upstreams": [{"dial": "kh-app-blog:8080"}]}],
            "terminal": true
        })]
    );

    let resp = h
        .call(&apply(
            "blog",
            &["blog.example.com", "www.blog.example.com"],
            Upstream::Loopback { port: 20001 },
        ))
        .unwrap();
    assert!(matches!(
        resp.outcome,
        Outcome::Ok(OkDetail::RouteApplied {
            change: RouteChange::Replaced,
            ..
        })
    ));
    let routes = h.caddy.routes();
    assert_eq!(routes.len(), 1);
    assert_eq!(
        routes[0]["handle"][0]["upstreams"][0]["dial"],
        "127.0.0.1:20001"
    );

    // Every admin call used Host: localhost (Caddy's origin check).
    let seen = h.caddy.requests();
    assert!(seen.iter().all(|r| r.host == "localhost"));
    // The POSTs set the server's limits, once (see below).
    let methods = seen.iter().map(|r| r.method.as_str());
    let methods: Vec<_> = methods.filter(|m| *m != "POST").collect();
    assert_eq!(methods, ["GET", "PUT", "GET", "GET", "PATCH", "GET"]);
}

/// The routes array the installer bootstraps Caddy with.
fn bootstrap_routes() -> Vec<serde_json::Value> {
    let raw = include_str!("../../packaging/caddy/bootstrap.json");
    let cfg: serde_json::Value = serde_json::from_str(raw).unwrap();
    cfg["apps"]["http"]["servers"]["keelhost"]["routes"]
        .as_array()
        .unwrap()
        .clone()
}

#[test]
fn unrouted_hosts_get_404_and_app_routes_stay_in_front() {
    let initial = bootstrap_routes();
    let fallback = initial.last().unwrap().clone();
    assert_eq!(fallback["@id"], "keelhost-fallback");
    assert!(
        fallback.get("match").is_none(),
        "fallback must match every host"
    );
    assert_eq!(fallback["handle"][0]["handler"], "static_response");
    assert_eq!(fallback["handle"][0]["status_code"], 404);

    let h = Harness::start(None, initial);
    for (app, host) in [("blog", "blog.example.com"), ("shop", "shop.example.com")] {
        let resp = h
            .call(&apply(app, &[host], Upstream::Loopback { port: 20001 }))
            .unwrap();
        assert!(matches!(resp.outcome, Outcome::Ok(_)), "{resp:?}");
    }
    let ids = |h: &Harness| -> Vec<String> {
        h.caddy
            .routes()
            .iter()
            .map(|r| r["@id"].as_str().unwrap().to_owned())
            .collect()
    };
    assert_eq!(
        ids(&h),
        ["kh-route-shop", "kh-route-blog", "keelhost-fallback"]
    );

    let resp = h
        .call(&Request::new(
            43,
            Operation::CaddyRemoveRoute(kh_protocol::AppRef {
                app: AppName::parse("blog").unwrap(),
            }),
        ))
        .unwrap();
    assert!(matches!(resp.outcome, Outcome::Ok(_)), "{resp:?}");
    assert_eq!(ids(&h), ["kh-route-shop", "keelhost-fallback"]);
    assert_eq!(h.caddy.routes().last().unwrap(), &fallback);
}

#[test]
fn several_requests_on_one_connection() {
    use std::io::Write;
    let h = Harness::start(None, vec![]);
    let mut s = h.connect();
    for id in 1..=3 {
        s.write_all(&kh_protocol::encode_frame(&Request::new(id, Operation::Ping)).unwrap())
            .unwrap();
        let resp = keelhost_tests::read_response(&mut s).unwrap();
        assert_eq!(resp.id, id);
    }
}

#[test]
fn an_older_server_gets_its_limits_with_the_next_route() {
    let h = Harness::start(None, vec![]);
    let blog = || {
        apply(
            "blog",
            &["blog.example.com"],
            Upstream::Loopback { port: 20001 },
        )
    };
    let limits = |h: &Harness| {
        let all = h.caddy.requests();
        all.iter().filter(|r| r.method == "POST").count()
    };
    h.call(&blog()).unwrap();
    assert_eq!(limits(&h), 3);
    assert_eq!(h.caddy.server.lock().unwrap()["read_header_timeout"], "10s");
    // Set once: later routes leave the server's settings alone.
    h.call(&blog()).unwrap();
    assert_eq!(limits(&h), 3);
}
