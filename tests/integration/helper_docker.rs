//! panel -> helper -> Docker Engine API. The first test uses the in-process
//! fake; the second runs against a real daemon and is ignored by default:
//!
//!   KEELHOST_TEST_DOCKER=/run/docker.sock \
//!     cargo test -p keelhost-tests --test helper_docker -- --ignored
//!
//! The real build test also needs `gcc` with static libc and `tar`: it
//! builds a `FROM scratch` image so that no base image has to be pulled.

// Test-only crate: panicking on unexpected values is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

use keelhost_tests::{FAKE_DIGEST, Harness, current_uid};
use kh_protocol::{
    AppDeployment, AppName, AppRef, BuildImage, BuildLimits, ContainerState, ContextPath, EnvName,
    EnvValue, EnvVar, ErrorCode, ImageDigest, ImageRef, Limits, OkDetail, Operation, Outcome,
    PullImage, Request, RunApp,
};
use serde_json::json;

fn ok(h: &Harness, op: Operation) -> OkDetail {
    // Real builds pull base images; give them more than the usual 5 s.
    match h
        .call_with_timeout(&Request::new(7, op), Duration::from_secs(600))
        .unwrap()
        .outcome
    {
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
        volume: None,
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

/// A tiny static HTTP server, so the test image needs no base image.
const SERVER_C: &str = r#"
#include <netinet/in.h>
#include <string.h>
#include <sys/socket.h>
#include <unistd.h>
int main(void) {
    int s = socket(AF_INET, SOCK_STREAM, 0);
    int one = 1;
    setsockopt(s, SOL_SOCKET, SO_REUSEADDR, &one, sizeof one);
    struct sockaddr_in a = {0};
    a.sin_family = AF_INET;
    a.sin_port = htons(8080);
    if (bind(s, (struct sockaddr *)&a, sizeof a) || listen(s, 8)) return 1;
    const char *r = "HTTP/1.0 200 OK\r\nContent-Length: 6\r\n\r\nbuilt\n";
    for (;;) {
        int c = accept(s, 0, 0);
        if (c < 0) continue;
        char buf[512];
        (void)read(c, buf, sizeof buf);
        (void)write(c, r, strlen(r));
        close(c);
    }
}
"#;

/// Makes a tar build context from `files` (name, contents, mode). GNU tar
/// pads the archive to a 10 KiB record, which Docker leaves unread: this
/// checks that the helper still reads the whole answer.
fn context_tar(files: &[(&str, &[u8], u32)]) -> Vec<u8> {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    for (name, bytes, mode) in files {
        let path = dir.path().join(name);
        std::fs::write(&path, bytes).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(*mode)).unwrap();
    }
    let out = std::process::Command::new("tar")
        .args(["--owner=0", "--group=0", "-C"])
        .arg(dir.path())
        .args(["-cf", "-", "."])
        .output()
        .unwrap();
    assert!(out.status.success());
    out.stdout
}

fn build(app: &AppName, build: u64) -> Operation {
    Operation::DockerBuildImage(BuildImage {
        app: app.clone(),
        build,
        dockerfile: ContextPath::parse("Dockerfile").unwrap(),
        limits: BuildLimits {
            memory_mib: 256,
            cpu_millis: 1000,
        },
    })
}

#[test]
#[ignore = "needs a Docker daemon, gcc and tar; set KEELHOST_TEST_DOCKER and pass --ignored"]
fn build_and_run_against_real_docker() {
    let socket = std::env::var("KEELHOST_TEST_DOCKER").expect("KEELHOST_TEST_DOCKER");
    let h = Harness::start_with(Some(vec![current_uid()]), vec![], |c| {
        c.docker_socket = socket.into();
        c.io_timeout = Duration::from_secs(30);
    });
    let app = format!("b{}", std::process::id());
    let name = AppName::parse(&app).unwrap();

    let src = tempfile::tempdir().unwrap();
    std::fs::write(src.path().join("server.c"), SERVER_C).unwrap();
    let bin = src.path().join("server");
    let cc = std::process::Command::new("gcc")
        .args(["-static", "-O2", "-o"])
        .arg(&bin)
        .arg(src.path().join("server.c"))
        .status()
        .unwrap();
    assert!(cc.success(), "gcc -static failed");
    let server = std::fs::read(&bin).unwrap();
    let dockerfile =
        b"FROM scratch\nCOPY server /server\nUSER 1000:1000\nEXPOSE 8080\nCMD [\"/server\"]\n";

    ok(
        &h,
        Operation::DockerEnsureNetwork(AppRef { app: name.clone() }),
    );

    // A failing build comes back with the daemon's own error in the log.
    h.write_context(
        &app,
        1,
        &context_tar(&[(
            "Dockerfile",
            b"FROM scratch\nCOPY missing /missing\n",
            0o644,
        )]),
    );
    match h.call(&Request::new(1, build(&name, 1))).unwrap().outcome {
        Outcome::Err { code, message } => {
            assert_eq!(code, ErrorCode::Upstream, "{message}");
            assert!(message.contains(OkDetail::BUILD_LOG_MARKER), "{message}");
            assert!(message.contains("missing"), "{message}");
        }
        other => panic!("expected a failed build, got {other:?}"),
    }

    // A good build is labelled, tagged for this app and runnable by ID.
    h.write_context(
        &app,
        2,
        &context_tar(&[
            ("Dockerfile", dockerfile, 0o644),
            ("server", &server, 0o755),
        ]),
    );
    let OkDetail::ImageBuilt { image, log } = ok(&h, build(&name, 2)) else {
        panic!("expected ImageBuilt");
    };
    assert!(image.is_built() && image.is_pinned(), "{image:?}");
    assert_eq!(image.repository(), ImageRef::built_repository(&name));
    assert!(!log.is_empty());

    let mut run = run_app(&app, image, 8080, 29872);
    run.deployment = 2;
    ok(&h, Operation::DockerRunApp(run));
    let line = http_status(29872, Duration::from_secs(20));
    ok(
        &h,
        Operation::DockerRemoveAppContainer(AppDeployment {
            app: name,
            deployment: 2,
        }),
    );
    let line = line.expect("built app did not answer on 127.0.0.1:29872");
    assert!(line.contains(" 200 "), "{line}");
}

/// Packs `files` the way the panel does after a clone, builds the context
/// with the real daemon and serves it, then returns what `GET <path>` says
/// for each path.
fn build_with_panel_packer(
    h: &Harness,
    app: &str,
    kind: kh_deploy::source::ContextKind,
    files: &[(&str, &str)],
    port: u16,
    paths: &[&str],
) -> Vec<Option<String>> {
    let name = AppName::parse(app).unwrap();
    let checkout = tempfile::tempdir().unwrap();
    for (rel, text) in files {
        let path = checkout.path().join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    let dest = h.build_dir().join(app).join("1.tar");
    let config = kh_deploy::source::GitConfig::default();
    let (dockerfile, _) =
        kh_deploy::source::package(checkout.path(), &kind, &dest, &config).unwrap();
    ok(
        h,
        Operation::DockerEnsureNetwork(AppRef { app: name.clone() }),
    );
    let op = Operation::DockerBuildImage(BuildImage {
        app: name.clone(),
        build: 1,
        dockerfile: ContextPath::parse(&dockerfile).unwrap(),
        limits: BuildLimits {
            memory_mib: 512,
            cpu_millis: 1000,
        },
    });
    let OkDetail::ImageBuilt { image, .. } = ok(h, op) else {
        panic!("expected ImageBuilt");
    };
    ok(h, Operation::DockerRunApp(run_app(app, image, 8080, port)));
    let answers = paths
        .iter()
        .map(|p| http_get(port, p, Duration::from_secs(20)))
        .collect();
    ok(
        h,
        Operation::DockerRemoveAppContainer(AppDeployment {
            app: name,
            deployment: 1,
        }),
    );
    answers
}

/// First status line and body of `GET path` on 127.0.0.1:port, retried
/// until the app answers.
fn http_get(port: u16, path: &str, wait: Duration) -> Option<String> {
    let deadline = Instant::now() + wait;
    while Instant::now() < deadline {
        if let Ok(mut s) = TcpStream::connect(("127.0.0.1", port)) {
            let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
            let req = format!("GET {path} HTTP/1.0\r\nHost: localhost\r\n\r\n");
            if s.write_all(req.as_bytes()).is_ok() {
                let mut buf = Vec::new();
                let _ = s.read_to_end(&mut buf);
                let text = String::from_utf8_lossy(&buf).into_owned();
                if !text.is_empty() {
                    let status = text.lines().next().unwrap_or_default().to_owned();
                    let body = text.split("\r\n\r\n").nth(1).unwrap_or_default();
                    return Some(format!("{status}\n{body}"));
                }
            }
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    None
}

#[test]
#[ignore = "needs a Docker daemon that can pull caddy:2-alpine; set KEELHOST_TEST_DOCKER and pass --ignored"]
fn static_site_and_dockerfile_builds_against_real_docker() {
    let socket = std::env::var("KEELHOST_TEST_DOCKER").expect("KEELHOST_TEST_DOCKER");
    let h = Harness::start_with(Some(vec![current_uid()]), vec![], |c| {
        c.docker_socket = socket.into();
        c.io_timeout = Duration::from_secs(30);
        c.build_timeout = Duration::from_secs(600);
    });
    let pid = std::process::id();

    // A static site: files are served, dotfiles other than .well-known
    // never reach the image.
    let site = build_with_panel_packer(
        &h,
        &format!("s{pid}"),
        kh_deploy::source::ContextKind::StaticSite,
        &[
            ("index.html", "<h1>site</h1>\n"),
            (".env", "SECRET=1\n"),
            (
                ".well-known/security.txt",
                "Contact: mailto:x@example.com\n",
            ),
        ],
        29873,
        &[
            "/",
            "/.env",
            "/.well-known/security.txt",
            "/.keelhost.Dockerfile",
        ],
    );
    let [index, env, well_known, dockerfile] = &site[..] else {
        panic!("{site:?}");
    };
    let index = index.as_deref().expect("static site did not answer");
    assert!(
        index.starts_with("HTTP/1.") && index.contains(" 200 ") && index.contains("<h1>site</h1>"),
        "{index}"
    );
    assert!(
        env.as_deref().unwrap_or_default().contains(" 404 "),
        "{env:?}"
    );
    assert!(
        well_known
            .as_deref()
            .unwrap_or_default()
            .contains("Contact:"),
        "{well_known:?}"
    );
    assert!(
        dockerfile.as_deref().unwrap_or_default().contains(" 404 "),
        "{dockerfile:?}"
    );

    // A Dockerfile with a RUN step, built on the app's network.
    let built = build_with_panel_packer(
        &h,
        &format!("d{pid}"),
        kh_deploy::source::ContextKind::Dockerfile("Dockerfile".into()),
        &[(
            "Dockerfile",
            "FROM docker.io/library/caddy:2-alpine\n\
             RUN mkdir -p /srv && echo from-run > /srv/index.html\n\
             ENV XDG_CONFIG_HOME=/tmp XDG_DATA_HOME=/tmp\n\
             CMD [\"caddy\", \"file-server\", \"--root\", \"/srv\", \"--listen\", \":8080\"]\n",
        )],
        29874,
        &["/"],
    );
    let page = built[0].as_deref().expect("Dockerfile app did not answer");
    assert!(
        page.contains(" 200 ") && page.contains("from-run"),
        "{page}"
    );
}
