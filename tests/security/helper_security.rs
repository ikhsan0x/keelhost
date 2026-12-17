//! Security regression tests for keelhost-helper. Every helper or
//! kh-protocol security fix adds a case here (see CLAUDE.md).

// Test-only crate: panicking on unexpected values is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use keelhost_tests::{Harness, current_uid};
use kh_protocol::{
    AppDeployment, AppName, AppRef, ApplyRoute, EnvName, EnvValue, EnvVar, ErrorCode, Hostname,
    ImageRef, Limits, OkDetail, Operation, Outcome, PullImage, Request, RunApp, Upstream,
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
        Upstream::Loopback { port: 20001 },
    ));
    assert!(
        resp.is_none(),
        "helper must not answer an unauthorized peer"
    );
    assert!(h.caddy.requests().is_empty());
    assert!(h.docker.requests().is_empty());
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
            Upstream::Loopback { port: 20001 },
        ),
        apply(
            "blog",
            &["a.example.com"],
            Upstream::Loopback { port: 2019 },
        ),
        apply("blog", &["a.example.com"], Upstream::Loopback { port: 22 }),
        // The panel's own port and anything outside the app port range.
        apply(
            "blog",
            &["a.example.com"],
            Upstream::Loopback { port: 8470 },
        ),
        apply(
            "blog",
            &["a.example.com"],
            Upstream::Loopback { port: 3000 },
        ),
        apply(
            "blog",
            &["*.example.com"],
            Upstream::Loopback { port: 20001 },
        ),
        apply("blog", &[], Upstream::Loopback { port: 20001 }),
    ] {
        let resp = h.call(&req).unwrap();
        assert_eq!(err_code(&resp), ErrorCode::InvariantViolation, "{req:?}");
    }
    assert!(h.caddy.requests().is_empty());
    assert!(h.docker.requests().is_empty());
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
            Upstream::Loopback { port: 20001 },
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
            frame(r#"{"version":3,"id":1,"op":{"name":"shell.exec","args":{"cmd":"id"}}}"#),
            ErrorCode::Malformed,
        ),
        (
            frame(r#"{"version":9,"id":1,"op":{"name":"helper.ping"}}"#),
            ErrorCode::UnsupportedVersion,
        ),
        // An older panel talking to a v3 helper gets a clear answer.
        (
            frame(r#"{"version":1,"id":1,"op":{"name":"helper.ping"}}"#),
            ErrorCode::UnsupportedVersion,
        ),
        (
            frame(r#"{"version":2,"id":1,"op":{"name":"docker.stats"}}"#),
            ErrorCode::UnsupportedVersion,
        ),
        // docker.stats takes no arguments: no filter, no container name.
        (
            frame(
                r#"{"version":3,"id":1,"op":{"name":"docker.stats","args":{"name":"portainer"}}}"#,
            ),
            ErrorCode::Malformed,
        ),
        // docker.run_app has no field for privileged mode, binds or host networking.
        (
            frame(
                r#"{"version":3,"id":1,"op":{"name":"docker.run_app","args":{"app":"blog","deployment":1,"image":"nginx@sha256:1111111111111111111111111111111111111111111111111111111111111111","container_port":80,"host_port":20001,"limits":{"memory_mib":256,"cpu_millis":500,"pids":128},"env":[],"privileged":true}}}"#,
            ),
            ErrorCode::Malformed,
        ),
        (
            frame(
                r#"{"version":3,"id":1,"op":{"name":"caddy.apply_route","args":{"app":"blog","hosts":["blog.example.com"],"upstream":{"kind":"loopback","port":20001,"host":"0.0.0.0"}}}}"#,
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
    assert!(h.docker.requests().is_empty());
}

fn run_app(image: &str, host_port: u16) -> RunApp {
    RunApp {
        app: AppName::parse("blog").unwrap(),
        deployment: 1,
        image: ImageRef::parse(image).unwrap(),
        container_port: 8080,
        host_port,
        limits: Limits {
            memory_mib: 256,
            cpu_millis: 500,
            pids: 128,
        },
        env: vec![],
    }
}

const PINNED: &str =
    "nginx@sha256:1111111111111111111111111111111111111111111111111111111111111111";

#[test]
fn docker_invariant_violations_never_reach_docker() {
    let h = Harness::start(None, vec![]);
    let mut oversized = run_app(PINNED, 20001);
    oversized.limits.memory_mib = 1 << 20;
    let mut dup_env = run_app(PINNED, 20001);
    let var = EnvVar {
        name: EnvName::parse("A").unwrap(),
        value: EnvValue::parse("1").unwrap(),
    };
    dup_env.env = vec![var.clone(), var];
    let reserved = AppName::parse("keelhost").unwrap();
    for op in [
        // Unpinned image: the helper runs only content-addressed images.
        Operation::DockerRunApp(run_app("nginx:1.27", 20001)),
        // Host port outside the app range (here: the panel's port).
        Operation::DockerRunApp(run_app(PINNED, 8470)),
        Operation::DockerRunApp(oversized),
        Operation::DockerRunApp(dup_env),
        Operation::DockerEnsureNetwork(AppRef {
            app: reserved.clone(),
        }),
        Operation::DockerRemoveAppContainer(AppDeployment {
            app: reserved,
            deployment: 1,
        }),
        Operation::DockerAppStatus(AppDeployment {
            app: AppName::parse("blog").unwrap(),
            deployment: 0,
        }),
    ] {
        let resp = h.call(&Request::new(3, op.clone())).unwrap();
        assert_eq!(err_code(&resp), ErrorCode::InvariantViolation, "{op:?}");
    }
    assert!(h.docker.requests().is_empty());
}

#[test]
fn weakened_container_is_removed_and_never_started() {
    let h = Harness::start(None, vec![]);
    h.docker.state.lock().unwrap().tamper = Some(("CapAdd".into(), json!(["SYS_ADMIN"])));
    let resp = h
        .call(&Request::new(
            4,
            Operation::DockerRunApp(run_app(PINNED, 20001)),
        ))
        .unwrap();
    assert_eq!(err_code(&resp), ErrorCode::Upstream);
    assert!(h.docker.state.lock().unwrap().containers.is_empty());
    assert!(
        !h.docker
            .requests()
            .iter()
            .any(|r| r.path.ends_with("/start"))
    );
}

#[test]
fn foreign_containers_cannot_be_removed_or_inspected() {
    let h = Harness::start(None, vec![]);
    // A container with the derived name but without Keelhost's labels.
    h.docker.add_foreign_container("kh-app-blog-d1");
    let target = AppDeployment {
        app: AppName::parse("blog").unwrap(),
        deployment: 1,
    };
    for op in [
        Operation::DockerRemoveAppContainer(target.clone()),
        Operation::DockerAppStatus(target),
    ] {
        let resp = h.call(&Request::new(5, op)).unwrap();
        assert_eq!(err_code(&resp), ErrorCode::Conflict);
    }
    assert!(
        h.docker
            .state
            .lock()
            .unwrap()
            .containers
            .contains_key("kh-app-blog-d1")
    );
}

#[test]
fn pull_errors_inside_the_stream_are_reported() {
    let h = Harness::start(None, vec![]);
    h.docker.state.lock().unwrap().pull_error = Some("manifest unknown".into());
    let resp = h
        .call(&Request::new(
            6,
            Operation::DockerPullImage(PullImage {
                image: ImageRef::parse("nginx:1.27").unwrap(),
            }),
        ))
        .unwrap();
    assert_eq!(err_code(&resp), ErrorCode::Upstream);
    assert!(!matches!(
        resp.outcome,
        Outcome::Ok(OkDetail::ImagePulled { .. })
    ));
}

#[test]
fn stats_never_report_or_touch_foreign_containers() {
    let h = Harness::start(None, vec![]);
    // Unlabelled, but with a name the helper would use.
    h.docker.add_foreign_container("kh-app-blog-d1");
    // Claims to be managed, but its name is not the derived one.
    h.docker.add_labelled_container(
        "portainer",
        json!({"keelhost.managed": "true", "keelhost.app": "blog", "keelhost.deployment": "2"}),
    );
    // Claims to be managed under an invalid app name.
    h.docker.add_labelled_container(
        "kh-app-KEELHOST-d1",
        json!({"keelhost.managed": "true", "keelhost.app": "KEELHOST", "keelhost.deployment": "1"}),
    );
    let resp = h.call(&Request::new(8, Operation::DockerStats)).unwrap();
    let Outcome::Ok(OkDetail::ContainerStats {
        containers,
        truncated,
    }) = resp.outcome
    else {
        panic!("expected ContainerStats, got {resp:?}");
    };
    assert!(containers.is_empty(), "{containers:?}");
    assert!(!truncated);
    // Only the filtered list was read; no foreign container was inspected.
    for r in h.docker.requests() {
        assert!(
            r.path.starts_with("/v1.44/containers/json?"),
            "unexpected request {}",
            r.path
        );
    }
}
