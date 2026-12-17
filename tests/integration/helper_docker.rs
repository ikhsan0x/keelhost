//! panel -> helper -> Docker Engine API. The first test uses the in-process
//! fake; the second runs against a real daemon and is ignored by default:
//!
//!   KEELHOST_TEST_DOCKER=/run/docker.sock \
//!     cargo test -p keelhost-tests --test helper_docker -- --ignored

// Test-only crate: panicking on unexpected values is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

use keelhost_tests::{FAKE_DIGEST, Harness, current_uid};
use kh_protocol::{
    AppDeployment, AppName, AppRef, ContainerState, EnvName, EnvValue, EnvVar, ImageDigest,
    ImageRef, Limits, OkDetail, Operation, Outcome, PullImage, Request, RunApp,
};
use serde_json::json;

fn ok(h: &Harness, op: Operation) -> OkDetail {
    match h.call(&Request::new(7, op)).unwrap().outcome {
        Outcome::Ok(detail) => detail,
        Outcome::Err { code, message } => panic!("{code:?}: {message}"),
    }
}

fn run_app(app: &str, image: ImageRef, container_port: u16, host_port: u16) -> RunApp {
    RunApp {
        app: AppName::parse(app).unwrap(),
        deployment: 1,
        image,
        container_port,
        host_port,
        limits: Limits {
            memory_mib: 128,
            cpu_millis: 500,
            pids: 128,
        },
        env: vec![EnvVar {
            name: EnvName::parse("GREETING").unwrap(),
            value: EnvValue::parse("hello").unwrap(),
        }],
    }
}

/// Runs one deployment end to end and checks it with `check_running`.
fn deploy_cycle(h: &Harness, app: &str, image: &str, container_port: u16, host_port: u16) {
    let name = AppName::parse(app).unwrap();
    let OkDetail::ImagePulled { digest } = ok(
        h,
        Operation::DockerPullImage(PullImage {
            image: ImageRef::parse(image).unwrap(),
        }),
    ) else {
        panic!("expected ImagePulled");
    };
    let pinned = ImageRef::parse(image).unwrap().pinned_to(&digest);

    let net = ok(
        h,
        Operation::DockerEnsureNetwork(AppRef { app: name.clone() }),
    );
    assert!(matches!(net, OkDetail::NetworkReady { created: true, .. }));
    let again = ok(
        h,
        Operation::DockerEnsureNetwork(AppRef { app: name.clone() }),
    );
    assert!(matches!(
        again,
        OkDetail::NetworkReady { created: false, .. }
    ));

    let started = ok(
        h,
        Operation::DockerRunApp(run_app(app, pinned, container_port, host_port)),
    );
    let OkDetail::AppStarted { container, .. } = started else {
        panic!("expected AppStarted");
    };
    assert_eq!(container, format!("kh-app-{app}-d1"));

    let target = AppDeployment {
        app: name,
        deployment: 1,
    };
    let status = ok(h, Operation::DockerAppStatus(target.clone()));
    assert!(matches!(
        status,
        OkDetail::AppStatus {
            state: ContainerState::Running,
            ..
        }
    ));
    assert_eq!(
        ok(h, Operation::DockerRemoveAppContainer(target.clone())),
        OkDetail::AppRemoved { existed: true }
    );
    assert_eq!(
        ok(h, Operation::DockerRemoveAppContainer(target.clone())),
        OkDetail::AppRemoved { existed: false }
    );
    assert!(matches!(
        ok(h, Operation::DockerAppStatus(target)),
        OkDetail::AppStatus {
            state: ContainerState::Missing,
            ..
        }
    ));
}

#[test]
fn deploy_cycle_against_fake_docker() {
    let h = Harness::start(None, vec![]);
    deploy_cycle(&h, "blog", "nginx:1.27", 8080, 20001);
    let st = h.docker.state.lock().unwrap();
    assert_eq!(st.pulled, ["nginx:1.27"]);
    assert!(st.networks.contains_key("kh-net-blog"));
    drop(st);
    let create = h
        .docker
        .requests()
        .into_iter()
        .find(|r| r.path.starts_with("/v1.44/containers/create"))
        .unwrap();
    let body: serde_json::Value = serde_json::from_str(&create.body).unwrap();
    assert_eq!(body["Image"], json!(format!("nginx@{FAKE_DIGEST}")));
    assert_eq!(body["HostConfig"]["CapDrop"], json!(["ALL"]));
    assert_eq!(
        body["HostConfig"]["PortBindings"]["8080/tcp"][0]["HostIp"],
        "127.0.0.1"
    );
}

#[test]
fn stats_report_running_apps_against_fake_docker() {
    let h = Harness::start(None, vec![]);
    let name = AppName::parse("blog").unwrap();
    ok(
        &h,
        Operation::DockerEnsureNetwork(AppRef { app: name.clone() }),
    );
    let pinned = ImageRef::parse("nginx:1.27")
        .unwrap()
        .pinned_to(&ImageDigest::parse(FAKE_DIGEST).unwrap());
    ok(
        &h,
        Operation::DockerRunApp(run_app("blog", pinned, 8080, 20001)),
    );
    h.docker.add_foreign_container("portainer");
    let OkDetail::ContainerStats {
        containers,
        truncated,
    } = ok(&h, Operation::DockerStats)
    else {
        panic!("expected ContainerStats");
    };
    assert!(!truncated);
    assert_eq!(containers.len(), 1);
    let c = &containers[0];
    assert_eq!(c.app, name);
    assert_eq!(c.deployment, 1);
    assert_eq!(c.state, ContainerState::Running);
    assert_eq!(c.cpu_ns, 2_000_000_000);
    // usage minus inactive_file, as `docker stats` shows it.
    assert_eq!(c.mem_bytes, 20 * 1024 * 1024);
    assert_eq!(c.mem_limit_bytes, 128 * 1024 * 1024);
    assert_eq!((c.net_rx_bytes, c.net_tx_bytes), (1000, 2000));
    assert_eq!(c.blk_read_bytes, 4096);
    assert_eq!(c.pids, 3);
}

/// GETs `/` on 127.0.0.1:`port` until it answers or `deadline` passes.
fn http_status(port: u16, deadline: Duration) -> Option<String> {
    let start = Instant::now();
    while start.elapsed() < deadline {
        if let Ok(mut s) = TcpStream::connect(("127.0.0.1", port)) {
            s.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
            let _ = s.write_all(b"GET / HTTP/1.0\r\nHost: localhost\r\n\r\n");
            let mut buf = Vec::new();
            let _ = s.read_to_end(&mut buf);
            if let Some(line) = String::from_utf8_lossy(&buf).lines().next() {
                return Some(line.to_owned());
            }
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    None
}

#[test]
#[ignore = "needs a Docker daemon; set KEELHOST_TEST_DOCKER to its socket and pass --ignored"]
fn deploy_cycle_against_real_docker() {
    let socket = std::env::var("KEELHOST_TEST_DOCKER").expect("KEELHOST_TEST_DOCKER");
    let h = Harness::start_with(Some(vec![current_uid()]), vec![], |c| {
        c.docker_socket = socket.into();
        c.io_timeout = Duration::from_secs(30);
    });
    let app = format!("t{}", std::process::id());
    let image = "nginxinc/nginx-unprivileged:alpine";
    let name = AppName::parse(&app).unwrap();
    let OkDetail::ImagePulled { digest } = ok(
        &h,
        Operation::DockerPullImage(PullImage {
            image: ImageRef::parse(image).unwrap(),
        }),
    ) else {
        panic!("expected ImagePulled");
    };
    ok(
        &h,
        Operation::DockerEnsureNetwork(AppRef { app: name.clone() }),
    );
    let pinned = ImageRef::parse(image).unwrap().pinned_to(&digest);
    ok(
        &h,
        Operation::DockerRunApp(run_app(&app, pinned, 8080, 29871)),
    );
    let line = http_status(29871, Duration::from_secs(20));
    let target = AppDeployment {
        app: name,
        deployment: 1,
    };
    ok(&h, Operation::DockerRemoveAppContainer(target));
    let line = line.expect("app did not answer on 127.0.0.1:29871");
    assert!(line.contains(" 200 "), "{line}");
}
