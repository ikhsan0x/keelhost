//! panel -> helper -> Docker Engine API. The first test uses the in-process
//! fake; the second runs against a real daemon and is ignored by default:
//!
//!   KEELHOST_TEST_DOCKER=/run/docker.sock \
//!     cargo test -p keelhost-tests --test helper_docker -- --ignored
//!
//! The real build test also needs `gcc` with static libc and `tar`: it
//! builds a `FROM scratch` image so that no base image has to be pulled.
//! The volume test also needs root, loop devices and mkfs.ext4, and runs
//! only with `KEELHOST_TEST_VOLUMES=1`: it loop-mounts a real ext4 image.

// Test-only crate: panicking on unexpected values is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use keelhost_helper::volume::{VolumeConfig, VolumeOwner};
use keelhost_tests::{FAKE_DIGEST, Harness, current_uid};
use kh_protocol::{
    AppDeployment, AppName, AppRef, BuildImage, BuildLimits, ContainerState, ContextPath, EnvName,
    EnvValue, EnvVar, ErrorCode, ImageDigest, ImageRef, Limits, ListDir, LogStream, OkDetail,
    Operation, Outcome, PullImage, ReadFile, ReadLogs, Request, RunApp, VolumePath, WriteFile,
    WriteMode,
};
use serde_json::json;

#[path = "helper_docker/database.rs"]
mod database;
#[path = "helper_docker/images.rs"]
mod images;
#[path = "helper_docker/tasks.rs"]
mod tasks;
#[path = "helper_docker/volume_backup.rs"]
mod volume_backup;
#[path = "helper_docker/wordpress.rs"]
mod wordpress;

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
fn an_app_is_stopped_and_started_against_fake_docker() {
    let h = Harness::start(None, vec![]);
    let pinned = ImageRef::parse("nginx:1.27")
        .unwrap()
        .pinned_to(&ImageDigest::parse(FAKE_DIGEST).unwrap());
    ok(
        &h,
        Operation::DockerRunApp(run_app("blog", pinned, 8080, 20001)),
    );
    let target = AppDeployment {
        app: AppName::parse("blog").unwrap(),
        deployment: 1,
    };
    for was_running in [true, false] {
        assert_eq!(
            ok(&h, Operation::DockerStopApp(target.clone())),
            OkDetail::ContainerStopped { was_running }
        );
    }
    for was_running in [false, true] {
        assert_eq!(
            ok(&h, Operation::DockerStartApp(target.clone())),
            OkDetail::ContainerStarted { was_running }
        );
    }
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
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <unistd.h>
static void stop(int sig) { (void)sig; _exit(0); }
int main(void) {
    signal(SIGTERM, stop);
    int s = socket(AF_INET, SOCK_STREAM, 0);
    int one = 1;
    setsockopt(s, SOL_SOCKET, SO_REUSEADDR, &one, sizeof one);
    struct sockaddr_in a = {0};
    a.sin_family = AF_INET;
    a.sin_port = htons(8080);
    if (bind(s, (struct sockaddr *)&a, sizeof a) || listen(s, 8)) return 1;
    const char *greeting = getenv("GREETING");
    printf("greeting %s\n", greeting ? greeting : "none");
    fflush(stdout);
    fprintf(stderr, "listening\n");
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

    // Removing the container keeps the image, so a rollback can run the
    // same build again as a new deployment (ADR-0015).
    let mut run = run_app(&app, image, 8080, 29872);
    run.env = vec![EnvVar {
        name: EnvName::parse("GREETING").unwrap(),
        value: EnvValue::parse("hello-from-env").unwrap(),
    }];
    for deployment in [2, 3] {
        run.deployment = deployment;
        ok(&h, Operation::DockerRunApp(run.clone()));
        let line = http_status(29872, Duration::from_secs(20));
        if deployment == 3 {
            stop_start_and_logs(&h, &name, deployment);
        }
        ok(
            &h,
            Operation::DockerRemoveAppContainer(AppDeployment {
                app: name.clone(),
                deployment,
            }),
        );
        let line = line.expect("built app did not answer on 127.0.0.1:29872");
        assert!(line.contains(" 200 "), "{deployment}: {line}");
    }
}

/// Against a real container that answers on port 29872, prints its
/// `GREETING` at start and has `hello-from-env` in it.
fn stop_start_and_logs(h: &Harness, app: &AppName, deployment: u64) {
    let target = AppDeployment {
        app: app.clone(),
        deployment,
    };
    for was_running in [true, false] {
        assert_eq!(
            ok(h, Operation::DockerStopApp(target.clone())),
            OkDetail::ContainerStopped { was_running }
        );
    }
    assert!(matches!(
        ok(h, Operation::DockerAppStatus(target.clone())),
        OkDetail::AppStatus {
            state: ContainerState::Exited,
            ..
        }
    ));
    for was_running in [false, true] {
        assert_eq!(
            ok(h, Operation::DockerStartApp(target.clone())),
            OkDetail::ContainerStarted { was_running }
        );
    }
    let line = http_status(29872, Duration::from_secs(20)).expect("no answer after a restart");
    assert!(line.contains(" 200 "), "{line}");

    // Two starts, each with one line on both streams.
    let OkDetail::AppLogs { lines, truncated } = ok(
        h,
        Operation::DockerAppLogs(ReadLogs {
            app: app.clone(),
            deployment,
            lines: 100,
        }),
    ) else {
        panic!("expected AppLogs");
    };
    assert!(!truncated);
    let on = |stream| {
        lines
            .iter()
            .filter(|l| l.stream == stream)
            .map(|l| l.text.as_str())
            .collect::<Vec<_>>()
    };
    assert_eq!(on(LogStream::Stdout), ["greeting [GREETING]"; 2]);
    assert_eq!(on(LogStream::Stderr), ["listening"; 2]);
    assert!(lines.iter().all(|l| l.at.ends_with('Z')), "{lines:?}");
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
    let context = kh_deploy::source::package(checkout.path(), &kind, &dest, &config).unwrap();
    ok(
        h,
        Operation::DockerEnsureNetwork(AppRef { app: name.clone() }),
    );
    let op = Operation::DockerBuildImage(BuildImage {
        app: name.clone(),
        build: 1,
        dockerfile: ContextPath::parse(&context.dockerfile).unwrap(),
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

/// Recipes that Keelhost writes itself, in the container an app gets: no
/// root, nothing writable but `/tmp`. The projects have no dependencies, so
/// only the base images are downloaded.
#[test]
#[ignore = "needs a Docker daemon that can pull the Node, Bun, Go, Python and Caddy images; set KEELHOST_TEST_DOCKER and pass --ignored"]
fn detected_apps_build_and_run_against_real_docker() {
    let socket = std::env::var("KEELHOST_TEST_DOCKER").expect("KEELHOST_TEST_DOCKER");
    let h = Harness::start_with(Some(vec![current_uid()]), vec![], |c| {
        c.docker_socket = socket.into();
        c.io_timeout = Duration::from_secs(30);
        c.build_timeout = Duration::from_secs(600);
    });
    let pid = std::process::id();
    let detect = || kh_deploy::source::ContextKind::Detect(Default::default());

    let node = build_with_panel_packer(
        &h,
        &format!("n{pid}"),
        detect(),
        &[
            (
                "package.json",
                r#"{"scripts": {"build": "node make.js", "start": "node server.js"}}"#,
            ),
            (
                "make.js",
                "require('fs').writeFileSync('made.txt', 'made by the build')",
            ),
            (
                "server.js",
                "const page = require('fs').readFileSync('made.txt');\n\
                 require('http').createServer((_, res) => res.end(page)).listen(8080)",
            ),
        ],
        29875,
        &["/"],
    );
    let page = node[0].as_deref().expect("the Node app did not answer");
    assert!(
        page.contains(" 200 ") && page.contains("made by the build"),
        "{page}"
    );

    let bun = build_with_panel_packer(
        &h,
        &format!("b{pid}"),
        detect(),
        &[
            (
                "package.json",
                r#"{"module": "index.ts", "packageManager": "bun@1"}"#,
            ),
            (
                "index.ts",
                "Bun.serve({ port: 8080, fetch: () => new Response(`Bun ${typeof Bun.version}`) });",
            ),
        ],
        29876,
        &["/"],
    );
    let page = bun[0].as_deref().expect("the Bun app did not answer");
    assert!(
        page.contains(" 200 ") && page.contains("Bun string"),
        "{page}"
    );

    let go = build_with_panel_packer(
        &h,
        &format!("g{pid}"),
        detect(),
        &[
            ("go.mod", "module example.com/shop\n\ngo 1.22\n"),
            (
                "cmd/shop/main.go",
                "package main\n\nimport \"net/http\"\n\nfunc main() {\n\
                 \thttp.HandleFunc(\"/\", func(w http.ResponseWriter, _ *http.Request) {\n\
                 \t\tw.Write([]byte(\"a Go app\"))\n\t})\n\
                 \thttp.ListenAndServe(\":8080\", nil)\n}\n",
            ),
        ],
        29878,
        &["/"],
    );
    let page = go[0].as_deref().expect("the Go app did not answer");
    assert!(
        page.contains(" 200 ") && page.contains("a Go app"),
        "{page}"
    );

    let python = build_with_panel_packer(
        &h,
        &format!("y{pid}"),
        detect(),
        &[(
            "main.py",
            "from http.server import HTTPServer, SimpleHTTPRequestHandler\n\
             import sys\n\n\
             class Handler(SimpleHTTPRequestHandler):\n\
             \x20   def do_GET(self):\n\
             \x20       self.send_response(200)\n\
             \x20       self.end_headers()\n\
             \x20       self.wfile.write(sys.prefix.encode())\n\n\
             HTTPServer(('', 8080), Handler).serve_forever()\n",
        )],
        29879,
        &["/"],
    );
    let page = python[0].as_deref().expect("the Python app did not answer");
    assert!(
        page.contains(" 200 ") && page.contains("/opt/venv"),
        "{page}"
    );

    let pages = build_with_panel_packer(
        &h,
        &format!("p{pid}"),
        detect(),
        &[
            ("package.json", r#"{"scripts": {"build": "node make.js"}}"#),
            (
                "make.js",
                "const fs = require('fs'); fs.mkdirSync('dist'); \
                 fs.writeFileSync('dist/index.html', '<h1>one page</h1>')",
            ),
        ],
        29877,
        &["/", "/a/deep/link", "/make.js"],
    );
    let status = |i: usize| pages[i].as_deref().unwrap_or_default();
    assert!(
        status(0).contains(" 200 ") && status(0).contains("one page"),
        "{pages:?}"
    );
    assert!(
        status(1).contains(" 200 ") && status(1).contains("one page"),
        "{pages:?}"
    );
    // Only what the build made is served, not what it was made from.
    assert!(!status(2).contains("mkdirSync"), "{pages:?}");
}

/// Probes `/data` from inside the container and leaves its results there:
/// fills it past its size, tries to run a file from it, then waits. Static
/// C, so the image is `FROM scratch` and nothing has to be pulled.
const VOLUME_PROBE_C: &str = r#"
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>
static void put(const char *name, const char *text) {
    int fd = open(name, O_WRONLY | O_CREAT | O_TRUNC, 0644);
    if (fd >= 0) { ssize_t n = write(fd, text, strlen(text)); (void)n; close(fd); }
}
static int copy_self(const char *to) {
    int in = open("/probe", O_RDONLY), out = open(to, O_WRONLY | O_CREAT | O_TRUNC, 0755);
    if (in < 0 || out < 0) return -1;
    char buf[65536];
    ssize_t n;
    while ((n = read(in, buf, sizeof buf)) > 0) if (write(out, buf, n) != n) return -1;
    close(in); close(out);
    return 0;
}
TASK_C
int main(int argc, char **argv) {
    if (argc > 1) return task(argc, argv);
    if (chdir("/data")) return 1;
    put("hello", "kept\n");
    static char block[1 << 20];
    memset(block, 1, sizeof block);
    int fd = open("fill", O_WRONLY | O_CREAT | O_TRUNC, 0644);
    long long size = 0;
    int err = 0;
    for (int i = 0; i < 100; i++) {
        ssize_t n = write(fd, block, sizeof block);
        if (n < 0) { err = errno; break; }
        size += n;
        if (n < (ssize_t)sizeof block) { err = ENOSPC; break; }
    }
    if (!err && fsync(fd)) err = errno;
    close(fd);
    unlink("fill");
    char line[128];
    snprintf(line, sizeof line, "%d %lld\n", err, size);
    put("fill.result", line);
    int exec_err = -1;
    if (copy_self("/data/self") == 0) {
        char *args[] = {"/data/self", "child", 0};
        execv("/data/self", args);
        exec_err = errno;
    }
    snprintf(line, sizeof line, "%d\n", exec_err);
    put("exec.result", line);
    put("done", "");
    for (;;) pause();
}
"#;

/// The file manager sees what the app wrote, and what it writes looks to the
/// app like its own files. A full volume is reported and leaves nothing.
fn file_manager_shares_the_volume(h: &Harness, app: &AppName, data: &std::path::Path) {
    use std::os::unix::fs::MetadataExt;

    let path = |p: &str| VolumePath::parse(p).unwrap();
    let read = Operation::VolumeReadFile(ReadFile {
        app: app.clone(),
        path: path("hello"),
        offset: 0,
    });
    let OkDetail::FileChunk { data: bytes, .. } = ok(h, read) else {
        panic!("expected FileChunk");
    };
    assert_eq!(bytes.0, b"kept\n");

    let write = |upload, to: &str| {
        Operation::VolumeWriteFile(WriteFile {
            app: app.clone(),
            path: path(to),
            upload,
            write: WriteMode::Create,
        })
    };
    h.write_upload(1, b"from the panel");
    ok(h, write(1, "upload.txt"));
    let stored = data.join("upload.txt");
    assert_eq!(std::fs::read(&stored).unwrap(), b"from the panel");
    // Same owner as the files the container's root makes.
    let owner = |p: &std::path::Path| {
        let m = std::fs::metadata(p).unwrap();
        (m.uid(), m.gid())
    };
    assert_eq!(owner(&stored), owner(&data.join("hello")));

    h.write_upload(2, &vec![1; 80 * 1024 * 1024]);
    let full = h
        .call_with_timeout(&Request::new(2, write(2, "big")), Duration::from_secs(60))
        .unwrap();
    let Outcome::Err { code, message } = full.outcome else {
        panic!("80 MiB fit a 64 MiB volume");
    };
    assert_eq!(code, ErrorCode::Conflict);
    assert_eq!(message, "the volume is full");

    let list = Operation::VolumeListDir(ListDir {
        app: app.clone(),
        path: VolumePath::root(),
        offset: 0,
    });
    let OkDetail::DirListed { entries, .. } = ok(h, list) else {
        panic!("expected DirListed");
    };
    let mut names: Vec<_> = entries.iter().map(|e| e.name.as_str()).collect();
    names.sort_unstable();
    let expected = [
        "done",
        "exec.result",
        "fill.result",
        "hello",
        "self",
        "upload.txt",
    ];
    assert_eq!(names, expected);
}

/// Mounts volume images the way `keelhost-volumes.service` does, until told
/// to stop.
fn mount_unit(config: VolumeConfig, stop: Arc<AtomicBool>) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let sync = keelhost_helper::volume::sync_path(&config.dir);
        while !stop.load(Ordering::Relaxed) {
            if sync.exists() {
                let tools = keelhost_helper::volume::Tools::default();
                let failed = keelhost_helper::volume::mount_all(&config, &tools).unwrap();
                assert_eq!(failed, 0, "a volume could not be mounted");
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    })
}

fn wait_for(path: &std::path::Path, wait: Duration) -> bool {
    let deadline = Instant::now() + wait;
    while Instant::now() < deadline {
        if path.exists() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    false
}

/// A helper with real volumes. Needs root, loop devices and mkfs.ext4.
struct VolumeHost {
    h: Harness,
    volumes: VolumeConfig,
    stop: Arc<AtomicBool>,
    unit: std::cell::Cell<Option<std::thread::JoinHandle<()>>>,
    _root: tempfile::TempDir,
    /// One at a time: a helper removes tasks it does not know, and would
    /// take those of another helper on the same daemon.
    _turn: std::sync::MutexGuard<'static, ()>,
}

impl VolumeHost {
    fn start() -> Self {
        use std::os::unix::fs::PermissionsExt;
        static TURN: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
        let socket = std::env::var("KEELHOST_TEST_DOCKER").expect("KEELHOST_TEST_DOCKER");
        assert_eq!(
            std::env::var("KEELHOST_TEST_VOLUMES").as_deref(),
            Ok("1"),
            "set KEELHOST_TEST_VOLUMES=1: this test loop-mounts as root"
        );
        assert_eq!(current_uid(), 0, "loop mounts need root");

        let root = tempfile::tempdir().unwrap();
        // Like /var/lib: a remapped container root may walk through, not list.
        std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o711)).unwrap();
        let dir = root.path().join("volumes");
        std::fs::create_dir(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o711)).unwrap();
        let mut volumes = VolumeConfig::new(dir.clone());
        // With KEELHOST_TEST_USERNS=1 the daemon runs with `userns-remap:
        // default` and `data/` belongs to dockremap's range, as in production;
        // without it container root is uid 0.
        if std::env::var("KEELHOST_TEST_USERNS").as_deref() != Ok("1") {
            volumes.owner = VolumeOwner::Fixed { uid: 0, gid: 0 };
        }
        volumes.min_free_bytes = 0;
        volumes.mount_timeout = Duration::from_secs(20);

        let stop = Arc::new(AtomicBool::new(false));
        let unit = mount_unit(volumes.clone(), stop.clone());
        let h = Harness::start_with(Some(vec![current_uid()]), vec![], |c| {
            c.docker_socket = socket.into();
            c.io_timeout = Duration::from_secs(60);
            c.volumes = Some(volumes.clone());
        });
        VolumeHost {
            h,
            volumes,
            stop,
            unit: std::cell::Cell::new(Some(unit)),
            _root: root,
            _turn: turn,
        }
    }

    /// Stops mounting, so that volumes can be unmounted.
    fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(unit) = self.unit.take() {
            unit.join().unwrap();
        }
    }
}

#[test]
#[ignore = "needs root, loop devices, mkfs.ext4, gcc and a Docker daemon; \
            set KEELHOST_TEST_DOCKER and KEELHOST_TEST_VOLUMES=1 and pass --ignored"]
fn volume_is_mounted_bound_and_capped_against_real_docker() {
    use std::os::unix::fs::PermissionsExt;

    use kh_protocol::{EnsureVolume, MountPath, VolumeKind};

    let env = VolumeHost::start();
    let (h, volumes, dir) = (&env.h, &env.volumes, &env.volumes.dir);
    let app = format!("v{}", std::process::id());
    let name = AppName::parse(&app).unwrap();
    let ensure = || {
        Operation::VolumeEnsure(EnsureVolume {
            app: name.clone(),
            kind: VolumeKind::App,
            size_mib: 64,
        })
    };

    assert_eq!(
        ok(h, ensure()),
        OkDetail::VolumeReady {
            created: true,
            size_bytes: 64 * 1024 * 1024
        }
    );
    assert_eq!(
        ok(h, ensure()),
        OkDetail::VolumeReady {
            created: false,
            size_bytes: 64 * 1024 * 1024
        }
    );
    let mount = dir.join("mnt").join(&app);
    let table = std::fs::read_to_string("/proc/self/mountinfo").unwrap();
    let line = table
        .lines()
        .find(|l| l.split(' ').nth(4) == Some(mount.to_str().unwrap()))
        .expect("volume is not in the mount table");
    for flag in ["nosuid", "nodev", "noexec", "noatime"] {
        assert!(line.contains(flag), "{flag} missing: {line}");
    }
    let owner = match &volumes.owner {
        VolumeOwner::Fixed { uid, .. } => *uid,
        VolumeOwner::DockerRemap { subuid, .. } => keelhost_helper::volume::subid_start(
            &std::fs::read_to_string(subuid).unwrap(),
            keelhost_helper::volume::REMAP_USER,
        )
        .unwrap(),
    };
    let meta = std::fs::metadata(mount.join("data")).unwrap();
    assert_eq!(std::os::unix::fs::MetadataExt::uid(&meta), owner);
    assert_eq!(meta.permissions().mode() & 0o7777, 0o1777);

    ok(
        h,
        Operation::DockerEnsureNetwork(AppRef { app: name.clone() }),
    );
    let src = tempfile::tempdir().unwrap();
    let probe = VOLUME_PROBE_C.replace("TASK_C\n", tasks::TASK_C);
    std::fs::write(src.path().join("probe.c"), probe).unwrap();
    let bin = src.path().join("probe");
    let cc = std::process::Command::new("gcc")
        .args(["-static", "-O2", "-o"])
        .arg(&bin)
        .arg(src.path().join("probe.c"))
        .status()
        .unwrap();
    assert!(cc.success(), "gcc -static failed");
    h.write_context(
        &app,
        1,
        &context_tar(&[
            (
                "Dockerfile",
                b"FROM scratch\nCOPY probe /probe\nCMD [\"/probe\"]\n",
                0o644,
            ),
            ("probe", &std::fs::read(&bin).unwrap(), 0o755),
        ]),
    );
    let OkDetail::ImageBuilt { image, .. } = ok(h, build(&name, 1)) else {
        panic!("expected ImageBuilt");
    };
    let mut run = run_app(&app, image, 8080, 29873);
    run.volume = Some(MountPath::parse("/data").unwrap());
    ok(h, Operation::DockerRunApp(run.clone()));

    let data = mount.join("data");
    let finished = wait_for(&data.join("done"), Duration::from_secs(60));
    let read = |f: &str| std::fs::read_to_string(data.join(f)).unwrap_or_default();
    let (fill, hello, exec) = (read("fill.result"), read("hello"), read("exec.result"));
    let listed = ok(h, Operation::VolumeList);

    file_manager_shares_the_volume(h, &name, &data);
    tasks::tasks_run_beside_the_app(h, &run, &data);

    let target = AppDeployment {
        app: name.clone(),
        deployment: 1,
    };
    // A start accepts the app's own volume, and the app runs on it again.
    ok(h, Operation::DockerStopApp(target.clone()));
    std::fs::remove_file(data.join("done")).unwrap();
    let started = h.call(&Request::new(1, Operation::DockerStartApp(target.clone())));
    let ran_again = wait_for(&data.join("done"), Duration::from_secs(60));

    ok(h, Operation::DockerRemoveAppContainer(target));
    env.stop();
    let umount = std::process::Command::new("umount")
        .arg(&mount)
        .status()
        .unwrap();

    assert!(finished, "the probe did not finish");
    let started = started.unwrap().outcome;
    assert!(
        matches!(started, Outcome::Ok(OkDetail::ContainerStarted { .. })),
        "{started:?}"
    );
    assert!(ran_again, "the app did not run on its volume after a start");
    assert_eq!(hello, "kept\n");
    // The quota: writing 100 MiB stops with ENOSPC (28) at 64 MiB or less.
    let mut parts = fill.split_whitespace();
    let err: i32 = parts.next().unwrap().parse().unwrap();
    let size: u64 = parts.next().unwrap().parse().unwrap();
    assert_eq!(err, 28, "{fill}");
    assert!(size <= 64 * 1024 * 1024, "{size}");
    // noexec reaches the container's bind mount: execve fails with EACCES (13).
    assert_eq!(exec.trim(), "13", "a file on the volume could be run");
    let OkDetail::Volumes { volumes, .. } = listed else {
        panic!("expected Volumes");
    };
    let mine = volumes
        .iter()
        .find(|v| v.app == name)
        .expect("volume not listed");
    assert!(mine.mounted);
    assert_eq!(mine.size_bytes, 64 * 1024 * 1024);
    assert!(umount.success());
}
