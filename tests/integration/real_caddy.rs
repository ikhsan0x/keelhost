//! The web protection of an app (ADR-0029) and the panel's public address
//! (ADR-0035) through a real Caddy, with the configuration Keelhost
//! installs. Ignored by default:
//!
//!   packaging/caddy/build-caddy.sh /tmp/caddy
//!   KEELHOST_TEST_CADDY=/tmp/caddy/caddy \
//!     cargo test -p keelhost-tests --test real_caddy -- --ignored

// Test-only crate: panicking on unexpected values is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use keelhost_helper::caddy::CaddyAdmin;
use keelhost_helper::public_api;
use kh_protocol::{AppName, ApplyRoute, Hostname, IpNet, SetPublicApi, Upstream, WebProtection};
use serde_json::{Value, json};

struct Caddy {
    process: Child,
    port: u16,
    admin: CaddyAdmin,
}

impl Drop for Caddy {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

fn free_port() -> u16 {
    let probe = TcpListener::bind("127.0.0.1:0").unwrap();
    probe.local_addr().unwrap().port()
}

fn start(dir: &Path) -> Caddy {
    start_with(dir, |_| {})
}

fn start_with(dir: &Path, change: impl Fn(&mut Value)) -> Caddy {
    let program = std::env::var("KEELHOST_TEST_CADDY").expect("KEELHOST_TEST_CADDY=<path>");
    let bootstrap = include_str!("../../packaging/caddy/bootstrap.json");
    let mut config: Value = serde_json::from_str(bootstrap).unwrap();
    let socket = dir.join("admin.sock");
    let port = free_port();
    config["admin"]["listen"] = json!(format!("unix/{}|0600", socket.display()));
    let server = &mut config["apps"]["http"]["servers"]["keelhost"];
    server["listen"] = json!([format!("127.0.0.1:{port}")]);
    server["automatic_https"] = json!({ "disable": true });
    // As a server that was installed before the limits.
    server
        .as_object_mut()
        .unwrap()
        .remove("read_header_timeout");
    change(&mut config);
    let file = dir.join("caddy.json");
    std::fs::write(&file, config.to_string()).unwrap();
    let process = Command::new(program)
        .args(["run", "--config"])
        .arg(&file)
        .env("HOME", dir)
        .env("XDG_DATA_HOME", dir)
        .env("XDG_CONFIG_HOME", dir)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let end = Instant::now() + Duration::from_secs(10);
    while TcpStream::connect(("127.0.0.1", port)).is_err() || !socket.exists() {
        assert!(Instant::now() < end, "Caddy did not start");
        std::thread::sleep(Duration::from_millis(50));
    }
    let admin = CaddyAdmin::new(&socket, "keelhost", Duration::from_secs(5));
    Caddy {
        process,
        port,
        admin,
    }
}

/// An app that answers every path, and says so. `/own` sends headers of
/// its own.
fn app() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
            let first = lines.next().unwrap().unwrap();
            while lines.next().is_some_and(|l| !l.unwrap().is_empty()) {}
            if first.contains("/ws") {
                let switch = "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\n\
                              Connection: Upgrade\r\n\r\nhello";
                let _ = stream.write_all(switch.as_bytes());
                continue;
            }
            let own = if first.contains("/own") {
                "Strict-Transport-Security: max-age=1\r\nX-Content-Type-Options: own\r\n"
            } else {
                ""
            };
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nServer: secret/1.0\r\nX-Powered-By: PHP/5\r\n{own}\
                 Content-Length: 3\r\nConnection: close\r\n\r\napp"
            );
        }
    });
    port
}

impl Caddy {
    /// Status and head of the answer, in lower case.
    fn get(&self, path: &str) -> (u16, String) {
        let mut s = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        write!(
            s,
            "GET {path} HTTP/1.1\r\nHost: blog.example.com\r\nConnection: close\r\n\r\n"
        )
        .unwrap();
        let mut text = String::new();
        s.read_to_string(&mut text).unwrap();
        let status = text.split(' ').nth(1).unwrap().parse().unwrap();
        (status, text.to_ascii_lowercase())
    }

    fn protect(&self, app: u16, enabled: bool, allow_from: &[&str]) {
        let route = ApplyRoute {
            app: AppName::parse("blog").unwrap(),
            hosts: vec![Hostname::parse("blog.example.com").unwrap()],
            upstream: Upstream::Loopback { port: app },
            protection: WebProtection {
                enabled,
                allow_from: allow_from
                    .iter()
                    .map(|n| IpNet::parse(n).unwrap())
                    .collect(),
            },
        };
        self.admin.apply_route(&route).unwrap();
    }
}

#[test]
#[ignore = "needs KEELHOST_TEST_CADDY=<path of a Caddy 2.11 program>"]
fn protection_through_a_real_caddy() {
    let dir = tempfile::tempdir().unwrap();
    let caddy = start(dir.path());
    let app = app();

    caddy.protect(app, true, &[]);
    let (status, head) = caddy.get("/");
    assert_eq!(status, 200, "{head}");
    assert!(
        head.contains("strict-transport-security: max-age=15552000"),
        "{head}"
    );
    assert!(head.contains("x-content-type-options: nosniff"), "{head}");
    assert!(
        !head.contains("secret/1.0") && !head.contains("php/5"),
        "{head}"
    );
    assert!(!head.contains("server:"), "{head}");
    // An app that decides for itself keeps its own headers.
    let (_, head) = caddy.get("/own");
    assert!(
        head.contains("max-age=1\r\n") && !head.contains("15552000"),
        "{head}"
    );
    assert!(
        head.contains("options: own") && !head.contains("nosniff"),
        "{head}"
    );

    for hidden in [
        "/.env",
        "/.ENV",
        "/%2eenv",
        "/a/../.env",
        "//.env",
        "/shop/.env.production",
        "/.git/config",
        "/x/.git/HEAD",
        "/.git",
        "/.%67it/config",
        "/.git%2fconfig",
        "/.svn/entries",
        "/.aws/credentials",
        "/.DS_Store",
    ] {
        assert_eq!(caddy.get(hidden).0, 404, "{hidden}");
    }
    for shown in [
        "/.well-known/acme",
        "/environment",
        "/repo.git/info/refs",
        "/docs/env",
        "/.github/readme",
    ] {
        assert_eq!(caddy.get(shown).0, 200, "{shown}");
    }

    // Connections that switch protocol, as WebSockets do, get through.
    let mut ws = TcpStream::connect(("127.0.0.1", caddy.port)).unwrap();
    ws.write_all(
        b"GET /ws HTTP/1.1\r\nHost: blog.example.com\r\nConnection: Upgrade\r\n\
          Upgrade: websocket\r\n\r\n",
    )
    .unwrap();
    ws.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut text = String::new();
    ws.read_to_string(&mut text).unwrap();
    assert!(
        text.starts_with("HTTP/1.1 101") && text.ends_with("hello"),
        "{text}"
    );

    // Only named addresses; 127.0.0.1 is who asks here.
    caddy.protect(app, true, &["203.0.113.0/24", "2001:db8::/32"]);
    let (status, head) = caddy.get("/");
    assert_eq!(status, 403);
    assert!(!head.contains("app"), "{head}");
    caddy.protect(app, true, &["203.0.113.0/24", "127.0.0.0/8"]);
    assert_eq!(caddy.get("/").0, 200);
    assert_eq!(caddy.get("/.env").0, 404);

    // Off: exactly what the app sends.
    caddy.protect(app, false, &[]);
    let (status, head) = caddy.get("/.env");
    assert_eq!(status, 200);
    assert!(!head.contains("nosniff"), "{head}");

    // A client that never finishes its request is cut off after 10 s.
    let mut slow = TcpStream::connect(("127.0.0.1", caddy.port)).unwrap();
    slow.write_all(b"GET / HTTP/1.1\r\nHost: blog.example.com\r\n")
        .unwrap();
    slow.set_read_timeout(Some(Duration::from_secs(20)))
        .unwrap();
    let began = Instant::now();
    let _ = slow.read_to_end(&mut Vec::new());
    let took = began.elapsed().as_secs_f64();
    assert!((8.0..14.0).contains(&took), "cut off after {took} s");
}

/// Stands in for the panel's second listener: remembers what it got and
/// answers 202.
fn second_listener() -> std::sync::mpsc::Receiver<String> {
    let listener = TcpListener::bind(("127.0.0.1", public_api::PORT)).unwrap();
    let (tell, got) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
            let mut head = String::new();
            while let Some(Ok(line)) = lines
                .next()
                .filter(|l| l.as_ref().is_ok_and(|l| !l.is_empty()))
            {
                head += &line.to_ascii_lowercase();
                head.push('\n');
            }
            let _ = tell.send(head);
            let answer = "HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
            let _ = stream.write_all(answer.as_bytes());
        }
    });
    got
}

/// A request over TLS, with Caddy's own test certificate. Returns the status.
fn https(port: u16, host: &str, method: &str, path: &str, more: &[&str]) -> String {
    let out = Command::new("curl")
        .args([
            "-sk",
            "--noproxy",
            "*",
            "--max-time",
            "10",
            "--path-as-is",
            "-o",
            "/dev/null",
        ])
        .args(["-w", "%{http_code}", "-X", method])
        .args(["--resolve", &format!("{host}:{port}:127.0.0.1")])
        .args(more)
        .arg(format!("https://{host}:{port}{path}"))
        .output()
        .unwrap();
    String::from_utf8(out.stdout).unwrap()
}

#[test]
#[ignore = "needs KEELHOST_TEST_CADDY=<path of a Caddy 2.11 program>, curl and port 8471"]
fn the_public_address_through_a_real_caddy() {
    let dir = tempfile::tempdir().unwrap();
    // Certificates from Caddy's local authority, and no port 80.
    let caddy = start_with(dir.path(), |config| {
        config["apps"]["http"]["servers"]["keelhost"]["automatic_https"] =
            json!({ "disable_redirects": true });
        config["apps"]["http"]["servers"]["keelhost"]["tls_connection_policies"] = json!([{}]);
        config["apps"]["tls"] = json!({
            "automation": { "policies": [{ "issuers": [{ "module": "internal" }] }] }
        });
        config["apps"]["pki"] =
            json!({ "certificate_authorities": { "local": { "install_trust": false } } });
    });
    let got = second_listener();
    let host = "hooks.example.com";
    let open = |host: Option<&str>| {
        let host = host.map(|h| Hostname::parse(h).unwrap());
        public_api::set(&caddy.admin, &SetPublicApi { host }).unwrap();
    };
    open(Some(host));
    // The certificate comes a moment after the route.
    let end = Instant::now() + Duration::from_secs(20);
    while https(caddy.port, host, "GET", "/", &[]) != "404" {
        assert!(Instant::now() < end, "no certificate");
        std::thread::sleep(Duration::from_millis(200));
    }
    assert!(got.try_recv().is_err(), "a stranger's GET / got through");

    let cookie = [
        "-H",
        "Cookie: __Host-kh_session=stolen",
        "-H",
        "X-Test: kept",
    ];
    for (method, path) in [
        ("POST", "/hooks/0123456789abcdef0123456789abcdef"),
        ("POST", "/api/apps/blog/deploy"),
        ("GET", "/api/jobs/7"),
    ] {
        assert_eq!(
            https(caddy.port, host, method, path, &cookie),
            "202",
            "{path}"
        );
        let head = got.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(
            head.starts_with(&format!("{} {path} http/1.1", method.to_lowercase())),
            "{head}"
        );
        assert!(head.contains("host: hooks.example.com"), "{head}");
        assert!(
            head.contains("x-test: kept") && !head.contains("cookie"),
            "{head}"
        );
    }
    for (method, path) in [
        ("GET", "/"),
        ("GET", "/hooks/0123456789abcdef0123456789abcdef"),
        ("POST", "/hooks"),
        ("GET", "/api/apps"),
        ("GET", "/api/apps/blog/deploy"),
        ("DELETE", "/api/apps/blog"),
        ("POST", "/api/apps/blog/x/deploy"),
        ("POST", "/api/apps/blog/stop"),
        ("POST", "/api/auth/login"),
        ("POST", "/api/jobs/7"),
        ("POST", "/hooks/../api/auth/login"),
        ("POST", "/api/apps/../auth/login"),
        ("PUT", "/api/settings/public-api"),
    ] {
        assert_eq!(
            https(caddy.port, host, method, path, &cookie),
            "404",
            "{method} {path}"
        );
        assert!(got.try_recv().is_err(), "{method} {path} got through");
    }
    // Another name does not lead there.
    assert_ne!(
        https(caddy.port, "blog.example.com", "POST", "/hooks/x", &[]),
        "202"
    );
    // Closed again.
    open(None);
    assert_ne!(https(caddy.port, host, "POST", "/hooks/x", &[]), "202");
    assert!(got.try_recv().is_err());
}

/// Tokens and signatures never travel in the clear.
#[test]
#[ignore = "needs KEELHOST_TEST_CADDY=<path of a Caddy 2.11 program>"]
fn the_public_address_answers_only_over_https() {
    let dir = tempfile::tempdir().unwrap();
    let caddy = start(dir.path());
    let host = Some(Hostname::parse("blog.example.com").unwrap());
    public_api::set(&caddy.admin, &SetPublicApi { host }).unwrap();
    let mut s = TcpStream::connect(("127.0.0.1", caddy.port)).unwrap();
    s.write_all(
        b"POST /hooks/x HTTP/1.1\r\nHost: blog.example.com\r\nContent-Length: 0\r\n\
          Connection: close\r\n\r\n",
    )
    .unwrap();
    let mut text = String::new();
    s.read_to_string(&mut text).unwrap();
    assert!(text.starts_with("HTTP/1.1 404"), "{text}");
}
