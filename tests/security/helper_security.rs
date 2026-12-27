//! Security regression tests for keelhost-helper. Every helper or
//! kh-protocol security fix adds a case here (see CLAUDE.md).

// Test-only crate: panicking on unexpected values is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::time::{Duration, Instant};

use keelhost_tests::{FAKE_BUILD_ID, Harness, VolumeEnv, current_uid, decode};
use kh_protocol::{
    AppDeployment, AppName, AppRef, ApplyRoute, BuildImage, BuildLimits, ContextPath, EnsureVolume,
    EnvName, EnvValue, EnvVar, ErrorCode, Hostname, ImageRef, Limits, MountPath, OkDetail,
    Operation, Outcome, PullImage, ReadLogs, Request, RunApp, RunTask, SetPublicApi, TaskCommand,
    Upstream, WebProtection,
};
use serde_json::json;

fn apply(app: &str, hosts: &[&str], upstream: Upstream) -> Request {
    Request::new(
        9,
        Operation::CaddyApplyRoute(ApplyRoute {
            app: AppName::parse(app).unwrap(),
            hosts: hosts.iter().map(|h| Hostname::parse(h).unwrap()).collect(),
            upstream,
            protection: WebProtection::default(),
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

fn public_api(host: Option<&str>) -> Request {
    let host = host.map(|h| Hostname::parse(h).unwrap());
    Request::new(9, Operation::CaddySetPublicApi(SetPublicApi { host }))
}

/// The panel can put its public address at a name. It cannot choose what is
/// behind it, take a name an app has, or reach it through an app's route.
#[test]
fn the_public_address_leads_to_the_second_port_and_nowhere_else() {
    let h = Harness::start(None, vec![]);
    let resp = h.call(&public_api(Some("*.example.com"))).unwrap();
    assert_eq!(err_code(&resp), ErrorCode::InvariantViolation);
    let resp = h
        .call(&apply(
            "blog",
            &["a.example.com"],
            Upstream::Loopback { port: 8471 },
        ))
        .unwrap();
    assert_eq!(err_code(&resp), ErrorCode::InvariantViolation);
    assert!(h.caddy.requests().is_empty());

    let blog = apply(
        "blog",
        &["blog.example.com"],
        Upstream::Loopback { port: 20001 },
    );
    assert!(matches!(h.call(&blog).unwrap().outcome, Outcome::Ok(_)));
    let resp = h.call(&public_api(Some("blog.example.com"))).unwrap();
    assert_eq!(err_code(&resp), ErrorCode::Conflict);

    let resp = h.call(&public_api(Some("hooks.example.com"))).unwrap();
    assert!(matches!(resp.outcome, Outcome::Ok(_)), "{resp:?}");
    let route = &h.caddy.routes()[0];
    assert_eq!(route["@id"], "kh-public-api");
    let text = route.to_string();
    assert_eq!(text.matches("\"dial\"").count(), 1);
    assert!(text.contains("127.0.0.1:8471") && !text.contains("8470"));
    // An app cannot take that name afterwards.
    let thief = apply(
        "shop",
        &["hooks.example.com"],
        Upstream::Loopback { port: 20002 },
    );
    assert_eq!(err_code(&h.call(&thief).unwrap()), ErrorCode::Conflict);

    // Moving it leaves one route; closing it leaves the app's.
    h.call(&public_api(Some("api.example.com"))).unwrap();
    assert_eq!(h.caddy.routes().len(), 2);
    for existed in [true, false] {
        let resp = h.call(&public_api(None)).unwrap();
        assert_eq!(
            resp.outcome,
            Outcome::Ok(OkDetail::RouteRemoved { existed })
        );
    }
    assert_eq!(h.caddy.routes().len(), 1);
    assert_eq!(h.caddy.routes()[0]["@id"], "kh-route-blog");
}

#[test]
fn web_protection_takes_a_switch_and_a_few_networks_only() {
    let h = Harness::start(None, vec![]);
    let mut many = apply(
        "blog",
        &["blog.example.com"],
        Upstream::Loopback { port: 20001 },
    );
    let Operation::CaddyApplyRoute(route) = &mut many.op else {
        unreachable!()
    };
    let one = kh_protocol::IpNet::parse("203.0.113.7").unwrap();
    route.protection.allow_from = vec![one; WebProtection::MAX_FROM + 1];
    let resp = h.call(&many).unwrap();
    assert_eq!(err_code(&resp), ErrorCode::InvariantViolation);
    for protection in [
        r#"{"enabled":true}"#,
        r#"{"enabled":true,"allow_from":["{http.request.host}"]}"#,
        r#"{"enabled":true,"allow_from":["private_ranges"]}"#,
        r#"{"enabled":true,"allow_from":[],"hidden":["/"]}"#,
        r#"{"enabled":true,"allow_from":[],"handle":[{"handler":"file_server"}]}"#,
    ] {
        let raw = format!(
            r#"{{"version":18,"id":1,"op":{{"name":"caddy.apply_route","args":{{"app":"blog","hosts":["blog.example.com"],"upstream":{{"kind":"loopback","port":20001}},"protection":{protection}}}}}}}"#
        );
        let mut bytes = u32::try_from(raw.len()).unwrap().to_be_bytes().to_vec();
        bytes.extend(raw.as_bytes());
        let resp = h.call_raw(&bytes).unwrap();
        assert_eq!(err_code(&resp), ErrorCode::Malformed, "{protection}");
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
            Upstream::Loopback { port: 20001 },
        ))
        .unwrap();
    assert_eq!(err_code(&resp), ErrorCode::Conflict);
    assert_eq!(h.caddy.routes(), vec![other]);
}

fn task_json(command: &str, extra: &str) -> String {
    format!(
        r#"{{"version":18,"id":1,"op":{{"name":"docker.run_task","args":{{"app":"blog","schedule":1,"image":"{PINNED}","command":{command},"timeout_secs":60,"limits":{{"memory_mib":256,"cpu_millis":500,"pids":128}},"env":[]{extra}}}}}}}"#
    )
}

#[test]
fn a_task_cannot_ask_for_a_shell_line_or_anything_about_its_container() {
    let ok = |json: String| kh_protocol::decode_request(json.as_bytes()).is_ok();
    assert!(ok(task_json(r#"["id"]"#, r#","volume":"/data""#)));
    for (command, extra) in [
        (r#""sh -c id""#, ""),
        ("[]", ""),
        (r#"["sh -c id"]"#, ""),
        (r#"["sh","a\u0000b"]"#, ""),
        (r#"["id"]"#, r#","privileged":true"#),
        (r#"["id"]"#, r#","volume":"../etc""#),
        (r#"["id"]"#, r#","host_port":20001"#),
        (r#"["id"]"#, r#","user":"root""#),
    ] {
        assert!(!ok(task_json(command, extra)), "{command} {extra}");
    }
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
            frame(r#"{"version":18,"id":1,"op":{"name":"shell.exec","args":{"cmd":"id"}}}"#),
            ErrorCode::Malformed,
        ),
        (
            frame(r#"{"version":19,"id":1,"op":{"name":"helper.ping"}}"#),
            ErrorCode::UnsupportedVersion,
        ),
        // An older panel talking to a v3 helper gets a clear answer.
        (
            frame(r#"{"version":1,"id":1,"op":{"name":"helper.ping"}}"#),
            ErrorCode::UnsupportedVersion,
        ),
        (
            frame(r#"{"version":3,"id":1,"op":{"name":"docker.stats"}}"#),
            ErrorCode::UnsupportedVersion,
        ),
        // docker.stats takes no arguments: no filter, no container name.
        (
            frame(
                r#"{"version":18,"id":1,"op":{"name":"docker.stats","args":{"name":"portainer"}}}"#,
            ),
            ErrorCode::Malformed,
        ),
        // docker.run_app has no field for privileged mode, binds or host networking.
        (
            frame(
                r#"{"version":18,"id":1,"op":{"name":"docker.run_app","args":{"app":"blog","deployment":1,"image":"nginx@sha256:1111111111111111111111111111111111111111111111111111111111111111","container_port":80,"host_port":20001,"limits":{"memory_mib":256,"cpu_millis":500,"pids":128},"env":[],"privileged":true}}}"#,
            ),
            ErrorCode::Malformed,
        ),
        (
            frame(
                r#"{"version":18,"id":1,"op":{"name":"caddy.apply_route","args":{"app":"blog","hosts":["blog.example.com"],"upstream":{"kind":"loopback","port":20001,"host":"0.0.0.0"},"protection":{"enabled":true,"allow_from":[]}}}}"#,
            ),
            ErrorCode::Malformed,
        ),
        // docker.build_image names no path or file: only an app, a build
        // number and a Dockerfile path inside the context.
        (
            frame(
                r#"{"version":18,"id":1,"op":{"name":"docker.build_image","args":{"app":"blog","build":1,"dockerfile":"Dockerfile","limits":{"memory_mib":512,"cpu_millis":1000},"context":"/etc"}}}"#,
            ),
            ErrorCode::Malformed,
        ),
        (
            frame(
                r#"{"version":18,"id":1,"op":{"name":"docker.build_image","args":{"app":"blog","build":1,"dockerfile":"../../etc/passwd","limits":{"memory_mib":512,"cpu_millis":1000}}}}"#,
            ),
            ErrorCode::Malformed,
        ),
        (
            frame(
                r#"{"version":18,"id":1,"op":{"name":"docker.build_image","args":{"app":"blog","build":1,"dockerfile":"Dockerfile","limits":{"memory_mib":512,"cpu_millis":1000,"network":"host"}}}}"#,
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

fn read_logs(app: &str, deployment: u64, lines: u16) -> ReadLogs {
    ReadLogs {
        app: AppName::parse(app).unwrap(),
        deployment,
        lines,
    }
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
        volume: None,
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
        Operation::DockerStopApp(target.clone()),
        Operation::DockerStartApp(target.clone()),
        Operation::DockerAppLogs(read_logs("blog", 1, 10)),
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
    // Looked at to read its labels, then left alone.
    for r in h.docker.requests() {
        assert!(
            r.path.ends_with("/json"),
            "unexpected {} {}",
            r.method,
            r.path
        );
    }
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

fn build(app: &str, build: u64) -> Operation {
    Operation::DockerBuildImage(BuildImage {
        app: AppName::parse(app).unwrap(),
        build,
        dockerfile: ContextPath::parse("Dockerfile").unwrap(),
        limits: BuildLimits {
            memory_mib: 512,
            cpu_millis: 1000,
        },
    })
}

fn built_image(resp: &kh_protocol::Response) -> ImageRef {
    match &resp.outcome {
        Outcome::Ok(OkDetail::ImageBuilt { image, .. }) => image.clone(),
        other => panic!("expected ImageBuilt, got {other:?}"),
    }
}

fn build_requests(h: &Harness) -> usize {
    h.docker
        .requests()
        .iter()
        .filter(|r| r.path.starts_with("/v1.44/build"))
        .count()
}

#[test]
fn build_runs_on_the_apps_network_and_the_image_is_run_by_id() {
    let h = Harness::start(None, vec![]);
    let context = b"not really a tar, the fake does not unpack it";
    h.write_context("blog", 7, context);
    let resp = h.call(&Request::new(1, build("blog", 7))).unwrap();
    let image = built_image(&resp);
    assert_eq!(
        image.as_str(),
        format!("keelhost.invalid/blog@{FAKE_BUILD_ID}")
    );
    let reqs = h.docker.requests();
    let b = reqs
        .iter()
        .find(|r| r.path.starts_with("/v1.44/build?"))
        .unwrap();
    assert_eq!(b.body_len, context.len());
    let query = decode(b.path.split_once('?').unwrap().1);
    for part in [
        "t=keelhost.invalid/blog:b7",
        "networkmode=kh-net-blog",
        "dockerfile=Dockerfile",
        "pull=1",
        "version=1",
    ] {
        assert!(query.contains(part), "{part} missing from {query}");
    }
    // The built image runs under its id, and the read-back checks it.
    let mut run = run_app(PINNED, 20001);
    run.image = image;
    let resp = h
        .call(&Request::new(2, Operation::DockerRunApp(run)))
        .unwrap();
    assert!(
        matches!(resp.outcome, Outcome::Ok(_)),
        "built image did not run: {resp:?}"
    );
    let st = h.docker.state.lock().unwrap();
    assert_eq!(st.containers["kh-app-blog-d1"].0["Image"], FAKE_BUILD_ID);
}

#[test]
fn build_context_must_be_a_plain_file_under_the_build_dir() {
    let h = Harness::start(None, vec![]);
    // Missing context.
    let resp = h.call(&Request::new(1, build("blog", 1))).unwrap();
    assert_eq!(err_code(&resp), ErrorCode::InvariantViolation);
    // A symlink to a file the panel may not read.
    std::fs::create_dir_all(h.build_dir().join("blog")).unwrap();
    std::os::unix::fs::symlink("/etc/passwd", h.build_dir().join("blog/2.tar")).unwrap();
    let resp = h.call(&Request::new(2, build("blog", 2))).unwrap();
    assert_eq!(err_code(&resp), ErrorCode::InvariantViolation);
    // A symlinked app directory.
    let elsewhere = h.dir.path().join("elsewhere");
    std::fs::create_dir(&elsewhere).unwrap();
    std::fs::write(elsewhere.join("3.tar"), b"x").unwrap();
    std::os::unix::fs::symlink(&elsewhere, h.build_dir().join("shop")).unwrap();
    let resp = h.call(&Request::new(3, build("shop", 3))).unwrap();
    assert_eq!(err_code(&resp), ErrorCode::InvariantViolation);
    // A hard link to another file.
    let original = h.dir.path().join("original");
    std::fs::write(&original, b"x").unwrap();
    std::fs::hard_link(&original, h.build_dir().join("blog/4.tar")).unwrap();
    let resp = h.call(&Request::new(4, build("blog", 4))).unwrap();
    assert_eq!(err_code(&resp), ErrorCode::InvariantViolation);
    // Build number 0 and a reserved app name.
    h.write_context("blog", 0, b"x");
    let resp = h.call(&Request::new(5, build("blog", 0))).unwrap();
    assert_eq!(err_code(&resp), ErrorCode::InvariantViolation);
    h.write_context("keelhost", 1, b"x");
    let resp = h.call(&Request::new(6, build("keelhost", 1))).unwrap();
    assert_eq!(err_code(&resp), ErrorCode::InvariantViolation);
    assert_eq!(build_requests(&h), 0);
}

#[test]
fn build_context_size_is_capped() {
    let h = Harness::start_with(None, vec![], |c| c.max_build_context_bytes = 16);
    h.write_context("blog", 1, &[0u8; 17]);
    let resp = h.call(&Request::new(1, build("blog", 1))).unwrap();
    assert_eq!(err_code(&resp), ErrorCode::InvariantViolation);
    assert_eq!(build_requests(&h), 0);
}

#[test]
fn an_app_cannot_run_or_pull_another_apps_build() {
    let h = Harness::start(None, vec![]);
    let mut run = run_app(PINNED, 20001);
    run.image = ImageRef::parse(&format!("keelhost.invalid/shop@{FAKE_BUILD_ID}")).unwrap();
    let resp = h
        .call(&Request::new(1, Operation::DockerRunApp(run)))
        .unwrap();
    assert_eq!(err_code(&resp), ErrorCode::InvariantViolation);
    for image in ["keelhost.invalid/blog:b1", "keelhost.invalid/blog"] {
        let resp = h
            .call(&Request::new(
                2,
                Operation::DockerPullImage(PullImage {
                    image: ImageRef::parse(image).unwrap(),
                }),
            ))
            .unwrap();
        assert_eq!(err_code(&resp), ErrorCode::InvariantViolation, "{image}");
    }
    assert!(h.docker.requests().is_empty());
}

#[test]
fn build_errors_come_back_with_the_log_tail() {
    let h = Harness::start(None, vec![]);
    h.docker.state.lock().unwrap().build_error = Some("COPY failed: no such file".into());
    h.write_context("blog", 1, b"x");
    let resp = h.call(&Request::new(1, build("blog", 1))).unwrap();
    let Outcome::Err { code, message } = &resp.outcome else {
        panic!("expected an error, got {resp:?}");
    };
    assert_eq!(*code, ErrorCode::Upstream);
    assert!(message.contains("COPY failed"), "{message}");
    assert!(message.contains("Step 2/2"), "{message}");
}

#[test]
fn a_build_without_keelhost_labels_is_not_accepted() {
    let h = Harness::start(None, vec![]);
    h.docker.state.lock().unwrap().build_drops_labels = true;
    h.write_context("blog", 1, b"x");
    let resp = h.call(&Request::new(1, build("blog", 1))).unwrap();
    assert_eq!(err_code(&resp), ErrorCode::Conflict);
}

#[test]
fn a_running_build_does_not_hold_up_other_operations() {
    let h = Harness::start(None, vec![]);
    h.docker.state.lock().unwrap().build_delay = Some(Duration::from_millis(1500));
    h.write_context("blog", 1, b"x");
    let builder = {
        let mut s = h.connect();
        s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        std::io::Write::write_all(
            &mut s,
            &kh_protocol::encode_frame(&Request::new(1, build("blog", 1))).unwrap(),
        )
        .unwrap();
        s
    };
    // Give the build time to reach the daemon.
    std::thread::sleep(Duration::from_millis(200));
    let start = Instant::now();
    let resp = h.call(&Request::new(2, Operation::DockerStats)).unwrap();
    assert!(matches!(resp.outcome, Outcome::Ok(_)), "{resp:?}");
    assert!(
        start.elapsed() < Duration::from_millis(1000),
        "stats waited for the build: {:?}",
        start.elapsed()
    );
    let mut builder = builder;
    let resp = keelhost_tests::read_response(&mut builder).unwrap();
    built_image(&resp);
}

// ---- Volumes (ADR-0012) ----
//
// The helper never mounts anything itself; `keelhost-volumes.service`
// does. These tests point the helper at a fake mount table and a fake
// /sys/block so "mounted" can be simulated without root.

fn ensure(app: &str, size_mib: u32) -> Request {
    Request::new(
        11,
        Operation::VolumeEnsure(EnsureVolume {
            kind: kh_protocol::VolumeKind::App,
            app: AppName::parse(app).unwrap(),
            size_mib,
        }),
    )
}

fn with_volume(path: &str) -> RunApp {
    let mut r = run_app(PINNED, 20001);
    r.volume = Some(MountPath::parse(path).unwrap());
    r
}

#[test]
fn volumes_are_refused_when_no_volume_dir_is_configured() {
    let h = Harness::start(None, vec![]);
    let resp = h.call(&ensure("blog", 64)).unwrap();
    assert_eq!(err_code(&resp), ErrorCode::Conflict);
    let resp = h
        .call(&Request::new(
            1,
            Operation::DockerRunApp(with_volume("/data")),
        ))
        .unwrap();
    assert_eq!(err_code(&resp), ErrorCode::Conflict);
    assert!(h.docker.requests().is_empty());
}

#[test]
fn volume_invariant_violations_are_rejected_before_any_disk_or_docker_work() {
    let env = VolumeEnv::start();
    for req in [
        ensure("blog", 1),
        ensure("blog", 2_000_000),
        ensure("keelhost", 64),
        Request::new(1, Operation::DockerRunApp(with_volume("/proc/self"))),
        Request::new(1, Operation::DockerRunApp(with_volume("/etc"))),
        Request::new(1, Operation::DockerRunApp(with_volume("/dev/shm"))),
    ] {
        let resp = env.h.call(&req).unwrap();
        assert_eq!(err_code(&resp), ErrorCode::InvariantViolation, "{req:?}");
    }
    assert!(!env.dir.join("images").exists());
    assert!(env.h.docker.requests().is_empty());
}

#[test]
fn a_volume_is_created_then_waits_for_the_mount_unit() {
    use std::os::unix::fs::PermissionsExt;
    let env = VolumeEnv::start();
    // Not mounted by anyone: the helper creates the image, asks the
    // mount unit, and gives up when the mount does not show.
    let resp = env.h.call(&ensure("blog", 64)).unwrap();
    assert_eq!(err_code(&resp), ErrorCode::Upstream);
    let image = env.image("blog");
    let meta = std::fs::metadata(&image).unwrap();
    assert_eq!(meta.len(), 64 << 20);
    assert_eq!(meta.permissions().mode() & 0o777, 0o600);
    assert!(env.dir.join(".sync").is_file());
    // No staging leftovers next to the image.
    let names: Vec<_> = std::fs::read_dir(env.dir.join("images"))
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(names, vec![std::ffi::OsString::from("blog.img")]);

    // The size is the quota and cannot be changed by asking again.
    let resp = env.h.call(&ensure("blog", 128)).unwrap();
    assert_eq!(err_code(&resp), ErrorCode::Conflict);

    // Running with a volume that is not mounted never reaches Docker.
    let resp = env
        .h
        .call(&Request::new(
            2,
            Operation::DockerRunApp(with_volume("/data")),
        ))
        .unwrap();
    assert_eq!(err_code(&resp), ErrorCode::Upstream);
    assert!(env.h.docker.requests().is_empty());

    env.fake_mount("blog", 7, &image);
    let resp = env.h.call(&ensure("blog", 64)).unwrap();
    match resp.outcome {
        Outcome::Ok(OkDetail::VolumeReady {
            created,
            size_bytes,
        }) => {
            assert!(!created);
            assert_eq!(size_bytes, 64 << 20);
        }
        other => panic!("{other:?}"),
    }

    let resp = env
        .h
        .call(&Request::new(
            3,
            Operation::DockerRunApp(with_volume("/data")),
        ))
        .unwrap();
    assert!(matches!(resp.outcome, Outcome::Ok(_)), "{resp:?}");
    let state = env.h.docker.state.lock().unwrap();
    let (create, _) = state.containers.values().next().unwrap();
    let mounts = &create["HostConfig"]["Mounts"];
    assert_eq!(mounts.as_array().unwrap().len(), 1);
    assert_eq!(
        mounts[0]["Source"],
        json!(env.dir.join("mnt/blog/data").to_str().unwrap())
    );
    assert_eq!(mounts[0]["Target"], json!("/data"));
    assert_eq!(create["HostConfig"]["Binds"], json!([]));
}

#[test]
fn a_mount_from_another_file_does_not_count() {
    let env = VolumeEnv::start();
    let _ = env.h.call(&ensure("blog", 64)).unwrap();
    // Something is mounted at blog's mount point, but its loop device is
    // backed by a different file: not blog's volume.
    let other = env.root.join("other.img");
    std::fs::write(&other, b"").unwrap();
    env.fake_mount("blog", 3, &other);
    let resp = env.h.call(&ensure("blog", 64)).unwrap();
    assert_eq!(err_code(&resp), ErrorCode::Upstream);
    let resp = env
        .h
        .call(&Request::new(
            1,
            Operation::DockerRunApp(with_volume("/data")),
        ))
        .unwrap();
    assert_eq!(err_code(&resp), ErrorCode::Upstream);
    assert!(env.h.docker.requests().is_empty());
}

#[test]
fn volume_paths_through_symlinks_are_refused() {
    let env = VolumeEnv::start();
    let elsewhere = env.root.join("elsewhere");
    std::fs::create_dir(&elsewhere).unwrap();
    std::os::unix::fs::symlink(&elsewhere, env.dir.join("images")).unwrap();
    let resp = env.h.call(&ensure("blog", 64)).unwrap();
    assert_eq!(err_code(&resp), ErrorCode::Internal);
    assert_eq!(std::fs::read_dir(&elsewhere).unwrap().count(), 0);

    let env = VolumeEnv::start();
    std::fs::create_dir(env.dir.join("images")).unwrap();
    let target = env.root.join("victim");
    std::fs::write(&target, b"keep me").unwrap();
    std::os::unix::fs::symlink(&target, env.image("blog")).unwrap();
    let resp = env.h.call(&ensure("blog", 64)).unwrap();
    assert_eq!(err_code(&resp), ErrorCode::Internal);
    assert_eq!(std::fs::read(&target).unwrap(), b"keep me");
}

#[test]
fn volume_list_reports_only_valid_app_images() {
    let env = VolumeEnv::start();
    let _ = env.h.call(&ensure("blog", 64)).unwrap();
    env.fake_mount("blog", 7, &env.image("blog"));
    let images = env.dir.join("images");
    std::fs::write(images.join("keelhost.img"), b"").unwrap();
    std::fs::write(images.join("Not An App.img"), b"").unwrap();
    std::fs::write(images.join("notes.txt"), b"").unwrap();
    let resp = env.h.call(&Request::new(5, Operation::VolumeList)).unwrap();
    match resp.outcome {
        Outcome::Ok(OkDetail::Volumes { volumes, truncated }) => {
            assert!(!truncated);
            assert_eq!(volumes.len(), 1);
            assert_eq!(volumes[0].app.as_str(), "blog");
            assert!(volumes[0].mounted);
            assert!(volumes[0].used_bytes.is_some());
        }
        other => panic!("{other:?}"),
    }
}

fn blog(deployment: u64) -> AppDeployment {
    AppDeployment {
        app: AppName::parse("blog").unwrap(),
        deployment,
    }
}

#[test]
fn stop_start_and_logs_check_their_arguments_first() {
    let h = Harness::start(None, vec![]);
    let reserved = AppDeployment {
        app: AppName::parse("keelhost").unwrap(),
        deployment: 1,
    };
    for op in [
        Operation::DockerStopApp(blog(0)),
        Operation::DockerStartApp(blog(0)),
        Operation::DockerStopApp(reserved.clone()),
        Operation::DockerStartApp(reserved),
        Operation::DockerAppLogs(read_logs("keelhost", 1, 10)),
        Operation::DockerAppLogs(read_logs("blog", 0, 10)),
        Operation::DockerAppLogs(read_logs("blog", 1, 0)),
        Operation::DockerAppLogs(read_logs("blog", 1, 501)),
    ] {
        let resp = h.call(&Request::new(3, op.clone())).unwrap();
        assert_eq!(err_code(&resp), ErrorCode::InvariantViolation, "{op:?}");
    }
    assert!(h.docker.requests().is_empty());
    // No such container: a clear refusal, and nothing is created.
    let resp = h
        .call(&Request::new(3, Operation::DockerStartApp(blog(1))))
        .unwrap();
    assert_eq!(err_code(&resp), ErrorCode::Conflict);
}

#[test]
fn logs_never_carry_environment_values() {
    let h = Harness::start(None, vec![]);
    let mut run = run_app(PINNED, 20001);
    run.env = vec![EnvVar {
        name: EnvName::parse("DATABASE_URL").unwrap(),
        value: EnvValue::parse("postgres://app:hunter22@db/app").unwrap(),
    }];
    h.call(&Request::new(1, Operation::DockerRunApp(run)))
        .unwrap();
    let at = "2026-12-21T10:00:00.000000000Z";
    h.docker.state.lock().unwrap().logs.insert(
        "kh-app-blog-d1".into(),
        vec![
            (1, format!("{at} using postgres://app:hunter22@db/app\n")),
            (
                2,
                format!("{at} \u{1b}[31mbad password hunter22\u{1b}[0m\n"),
            ),
            // One long line that Docker split in the middle of the value.
            (1, format!("{at} url=postgres://app:hun")),
            (1, format!("{at} ter22@db/app\n")),
        ],
    );
    let resp = h
        .call(&Request::new(
            2,
            Operation::DockerAppLogs(read_logs("blog", 1, 100)),
        ))
        .unwrap();
    let Outcome::Ok(OkDetail::AppLogs { lines, truncated }) = resp.outcome else {
        panic!("expected AppLogs, got {resp:?}");
    };
    assert!(!truncated);
    let texts: Vec<_> = lines.iter().map(|l| l.text.as_str()).collect();
    assert_eq!(
        texts,
        [
            "using [DATABASE_URL]",
            "bad password [DATABASE_URL]",
            "url=[DATABASE_URL]"
        ]
    );
}

#[test]
fn a_container_with_a_foreign_mount_is_not_started() {
    let h = Harness::start(None, vec![]);
    let labels = json!({"keelhost.managed": "true", "keelhost.app": "blog"});
    for host_config in [
        json!({"Mounts": [{"Type": "bind", "Source": "/etc", "Target": "/data"}]}),
        json!({"Binds": ["/:/host"]}),
    ] {
        h.docker.state.lock().unwrap().containers.insert(
            "kh-app-blog-d1".into(),
            (json!({"Labels": labels, "HostConfig": host_config}), false),
        );
        let resp = h
            .call(&Request::new(1, Operation::DockerStartApp(blog(1))))
            .unwrap();
        assert!(matches!(resp.outcome, Outcome::Err { .. }), "{resp:?}");
    }
    assert!(!h.docker.requests().iter().any(|r| r.method == "POST"));
}

fn task(schedule: u64) -> RunTask {
    let app = run_app(PINNED, 20001);
    RunTask {
        app: app.app,
        schedule,
        image: app.image,
        command: TaskCommand::parse(vec!["php".into(), "artisan".into()]).unwrap(),
        timeout_secs: 10,
        limits: app.limits,
        env: vec![EnvVar {
            name: EnvName::parse("API_KEY").unwrap(),
            value: EnvValue::parse("sk-live-12345").unwrap(),
        }],
        volume: None,
    }
}

fn run_task(h: &Harness, task: RunTask) -> kh_protocol::Response {
    let req = Request::new(4, Operation::DockerRunTask(task));
    h.call_with_timeout(&req, Duration::from_secs(30)).unwrap()
}

fn containers(h: &Harness) -> Vec<String> {
    let st = h.docker.state.lock().unwrap();
    st.containers.keys().cloned().collect()
}

#[test]
fn task_invariants_are_checked_before_docker() {
    let h = Harness::start(None, vec![]);
    let bad: [fn(&mut RunTask); 8] = [
        |t| t.app = AppName::parse("keelhost").unwrap(),
        |t| t.schedule = 0,
        |t| t.timeout_secs = 9,
        |t| t.timeout_secs = 3601,
        |t| t.image = ImageRef::parse("nginx:1.27").unwrap(),
        |t| t.image = ImageRef::parse(&format!("keelhost.invalid/shop@{FAKE_BUILD_ID}")).unwrap(),
        |t| t.limits.memory_mib = 0,
        |t| t.volume = Some(MountPath::parse("/etc").unwrap()),
    ];
    for (i, change) in bad.iter().enumerate() {
        let mut t = task(1);
        change(&mut t);
        let resp = run_task(&h, t);
        assert_eq!(err_code(&resp), ErrorCode::InvariantViolation, "case {i}");
    }
    assert!(h.docker.requests().is_empty());
}

#[test]
fn a_task_reports_its_end_without_secrets_and_is_removed() {
    let h = Harness::start(None, vec![]);
    {
        let mut st = h.docker.state.lock().unwrap();
        st.task_exit = Some(3);
        st.logs.insert(
            "kh-task-blog-s1".into(),
            vec![(
                2,
                "2026-12-21T10:00:00.000000000Z key sk-live-12345\n".into(),
            )],
        );
    }
    let resp = run_task(&h, task(1));
    let Outcome::Ok(OkDetail::TaskFinished {
        exit_code,
        timed_out,
        lines,
        ..
    }) = resp.outcome
    else {
        panic!("expected TaskFinished, got {resp:?}");
    };
    assert_eq!((exit_code, timed_out), (3, false));
    assert_eq!(lines[0].text, "key [API_KEY]");
    assert!(containers(&h).is_empty());
    let create = h
        .docker
        .requests()
        .into_iter()
        .find(|r| r.path.contains("/containers/create"))
        .unwrap();
    assert!(create.path.ends_with("?name=kh-task-blog-s1"));
    let body: serde_json::Value = serde_json::from_str(&create.body).unwrap();
    assert_eq!(body["Entrypoint"], json!(["php"]));
    assert_eq!(body["HostConfig"]["PortBindings"], json!({}));
    assert_eq!(body["HostConfig"]["CapDrop"], json!(["ALL"]));
}

#[test]
fn a_weakened_task_is_removed_and_never_started() {
    let h = Harness::start(None, vec![]);
    h.docker.state.lock().unwrap().tamper = Some(("Privileged".into(), json!(true)));
    let resp = run_task(&h, task(1));
    assert_eq!(err_code(&resp), ErrorCode::Upstream);
    assert!(containers(&h).is_empty());
    assert!(
        h.docker
            .requests()
            .iter()
            .all(|r| !r.path.ends_with("/start"))
    );
}

#[test]
fn a_task_is_stopped_at_its_time_limit() {
    let h = Harness::start(None, vec![]);
    let started = Instant::now();
    let resp = run_task(&h, task(1));
    assert!(started.elapsed() >= Duration::from_secs(10));
    let Outcome::Ok(OkDetail::TaskFinished {
        exit_code,
        timed_out,
        ..
    }) = resp.outcome
    else {
        panic!("expected TaskFinished, got {resp:?}");
    };
    assert!(timed_out);
    assert_ne!(exit_code, 0);
    assert!(containers(&h).is_empty());
}

#[test]
fn one_schedule_never_runs_twice_and_a_task_holds_up_nothing() {
    let h = Harness::start(None, vec![]);
    // Left behind by an earlier helper process: goes when the next starts.
    let left =
        json!({"keelhost.managed": "true", "keelhost.app": "blog", "keelhost.schedule": "1"});
    h.docker.add_labelled_container("kh-task-blog-s1", left);
    h.docker.add_foreign_container("kh-task-blog-s7");
    let wait_until_started = |name: &str| {
        let deadline = Instant::now() + Duration::from_secs(5);
        let running = |n: &str| {
            let st = h.docker.state.lock().unwrap();
            st.containers
                .get(n)
                .is_some_and(|(c, up)| *up && c.get("Entrypoint").is_some())
        };
        while !running(name) {
            assert!(Instant::now() < deadline, "{name} did not start");
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    std::thread::scope(|s| {
        let first = s.spawn(|| run_task(&h, task(1)));
        wait_until_started("kh-task-blog-s1");
        // The same schedule again, then a second and a third one.
        assert_eq!(err_code(&run_task(&h, task(1))), ErrorCode::Conflict);
        let second = s.spawn(|| run_task(&h, task(2)));
        wait_until_started("kh-task-blog-s2");
        assert_eq!(err_code(&run_task(&h, task(3))), ErrorCode::Conflict);
        // Tasks are no apps, and they block no other operation.
        let quick = Instant::now();
        let stats = h.call(&Request::new(1, Operation::DockerStats)).unwrap();
        assert!(matches!(
            stats.outcome,
            Outcome::Ok(OkDetail::ContainerStats { ref containers, .. }) if containers.is_empty()
        ));
        assert!(quick.elapsed() < Duration::from_secs(2));
        for t in [first, second] {
            let resp = t.join().unwrap();
            assert!(matches!(
                resp.outcome,
                Outcome::Ok(OkDetail::TaskFinished { .. })
            ));
        }
    });
    assert_eq!(containers(&h), ["kh-task-blog-s7"], "not Keelhost's");
}
