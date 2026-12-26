//! Test support: fake Caddy admin and Docker Engine APIs on Unix sockets
//! and a helper harness. Test-only code, so `unwrap`/`expect` are acceptable here.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    unreachable_pub
)]

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use keelhost_helper::{Config, Server};
use kh_protocol::{FRAME_HEADER_LEN, Request, Response, decode_len, decode_response, encode_frame};
use serde_json::{Value, json};

mod fake_docker;
mod firewall_env;
mod volume_env;
pub use fake_docker::{DockerState, FAKE_BUILD_ID, FAKE_DIGEST, FakeDocker, decode};
pub use firewall_env::{FirewallEnv, fake_firewall, sshd_says, wrong_passwords};
pub use volume_env::VolumeEnv;

/// One request the fake Caddy received.
#[derive(Debug, Clone)]
pub struct Seen {
    pub method: String,
    pub path: String,
    pub host: String,
    /// The body as text (lossy: build contexts are binary tar data).
    pub body: String,
    /// The body's length in bytes.
    pub body_len: usize,
}

/// In-memory stand-in for Caddy's admin API, covering only the endpoints
/// the helper uses: GET/POST the routes array, PUT routes/<index>,
/// GET/PATCH/DELETE /id/<id>.
#[derive(Debug, Clone)]
pub struct FakeCaddy {
    pub routes: Arc<Mutex<Vec<Value>>>,
    /// Settings of the server besides its routes, such as time limits.
    pub server: Arc<Mutex<serde_json::Map<String, Value>>>,
    pub seen: Arc<Mutex<Vec<Seen>>>,
    pub socket: PathBuf,
}

/// `idle_timeout` of `/config/apps/http/servers/keelhost/idle_timeout`.
fn server_field(path: &str) -> Option<&str> {
    path.strip_prefix("/config/apps/http/servers/keelhost/")
        .filter(|name| !name.starts_with("routes") && !name.contains('/'))
}

impl FakeCaddy {
    pub fn start(dir: &Path, initial_routes: Vec<Value>) -> Self {
        let socket = dir.join("caddy-admin.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let fake = FakeCaddy {
            routes: Arc::new(Mutex::new(initial_routes)),
            server: Arc::default(),
            seen: Arc::new(Mutex::new(Vec::new())),
            socket,
        };
        let worker = fake.clone();
        thread::spawn(move || {
            for stream in listener.incoming() {
                worker.handle(stream.unwrap());
            }
        });
        fake
    }

    fn handle(&self, stream: UnixStream) {
        let seen = read_http_request(&stream);
        self.seen.lock().unwrap().push(seen.clone());
        let Seen {
            method, path, body, ..
        } = seen;
        let (status, out) = self.route(&method, &path, &body);
        let mut stream = stream;
        // Answer GETs chunked, like Go's net/http does for larger bodies,
        // so the helper's chunked decoder is exercised.
        if method == "GET" && status == 200 {
            let mid = out.len() / 2;
            let (a, b) = out.split_at(mid);
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{a}\r\n{:x}\r\n{b}\r\n0\r\n\r\n",
                a.len(),
                b.len()
            );
            stream.write_all(resp.as_bytes()).unwrap();
        } else {
            let resp = format!(
                "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{out}",
                out.len()
            );
            stream.write_all(resp.as_bytes()).unwrap();
        }
    }

    fn route(&self, method: &str, path: &str, body: &str) -> (u16, String) {
        let mut routes = self.routes.lock().unwrap();
        let routes_path = "/config/apps/http/servers/keelhost/routes";
        let find = |routes: &Vec<Value>, id: &str| {
            routes
                .iter()
                .position(|r| r.get("@id").and_then(Value::as_str) == Some(id))
        };
        match (method, path) {
            ("GET", p) if routes_path.strip_suffix("/routes") == Some(p) => {
                let mut server = self.server.lock().unwrap().clone();
                server.insert("routes".into(), Value::Array(routes.clone()));
                (200, Value::Object(server).to_string())
            }
            ("POST", p) if server_field(p).is_some() => {
                let value = serde_json::from_str(body).unwrap();
                let name = server_field(p).unwrap().to_owned();
                self.server.lock().unwrap().insert(name, value);
                (200, String::new())
            }
            // Caddy inserts into an array on PUT .../routes/<index>.
            ("PUT", p) if p.starts_with(&format!("{routes_path}/")) => {
                match p[routes_path.len() + 1..].parse::<usize>() {
                    Ok(i) if i <= routes.len() => {
                        routes.insert(i, serde_json::from_str(body).unwrap());
                        (200, String::new())
                    }
                    _ => (400, json!({"error": "invalid array index"}).to_string()),
                }
            }
            ("GET", p) if p.starts_with("/id/") => match find(&routes, &p[4..]) {
                Some(i) => (200, routes[i].to_string()),
                None => (404, json!({"error": "unknown object ID"}).to_string()),
            },
            ("DELETE", p) if p.starts_with("/id/") => match find(&routes, &p[4..]) {
                Some(i) => {
                    routes.remove(i);
                    (200, String::new())
                }
                None => (404, json!({"error": "unknown object ID"}).to_string()),
            },
            ("PATCH", p) if p.starts_with("/id/") => match find(&routes, &p[4..]) {
                Some(i) => {
                    routes[i] = serde_json::from_str(body).unwrap();
                    (200, String::new())
                }
                None => (404, json!({"error": "unknown object ID"}).to_string()),
            },
            _ => (400, json!({"error": "unsupported in fake"}).to_string()),
        }
    }

    pub fn requests(&self) -> Vec<Seen> {
        self.seen.lock().unwrap().clone()
    }

    pub fn routes(&self) -> Vec<Value> {
        self.routes.lock().unwrap().clone()
    }
}

/// Reads one HTTP/1.1 request (request line, headers, Content-Length body).
pub fn read_http_request(stream: &UnixStream) -> Seen {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    let mut parts = line.split_whitespace();
    let method = parts.next().unwrap_or_default().to_owned();
    let path = parts.next().unwrap_or_default().to_owned();
    let mut host = String::new();
    let mut len = 0usize;
    loop {
        let mut h = String::new();
        reader.read_line(&mut h).unwrap();
        let h = h.trim_end();
        if h.is_empty() {
            break;
        }
        let (k, v) = h.split_once(':').unwrap();
        if k.eq_ignore_ascii_case("content-length") {
            len = v.trim().parse().unwrap();
        }
        if k.eq_ignore_ascii_case("host") {
            host = v.trim().to_owned();
        }
    }
    let mut body = vec![0u8; len];
    reader.read_exact(&mut body).unwrap();
    Seen {
        method,
        path,
        host,
        body_len: body.len(),
        body: String::from_utf8_lossy(&body).into_owned(),
    }
}

/// A helper server running in a background thread, plus its fakes.
#[derive(Debug)]
pub struct Harness {
    pub dir: tempfile::TempDir,
    pub helper_socket: PathBuf,
    pub caddy: FakeCaddy,
    pub docker: FakeDocker,
}

impl Harness {
    /// Starts a helper that allows `allowed_uids` (defaults to our own uid).
    pub fn start(allowed_uids: Option<Vec<u32>>, initial_routes: Vec<Value>) -> Self {
        Self::start_with(allowed_uids, initial_routes, |_| {})
    }

    /// Like `start`, with a hook to adjust the helper's config.
    pub fn start_with(
        allowed_uids: Option<Vec<u32>>,
        initial_routes: Vec<Value>,
        adjust: impl FnOnce(&mut Config),
    ) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let caddy = FakeCaddy::start(dir.path(), initial_routes);
        let docker = FakeDocker::start(dir.path());
        let helper_socket = dir.path().join("helper.sock");
        let build_dir = dir.path().join("builds");
        std::fs::create_dir(&build_dir).unwrap();
        let upload_dir = dir.path().join("uploads");
        std::fs::create_dir(&upload_dir).unwrap();
        let mut config = Config {
            build_dir,
            upload_dir,
            socket_path: helper_socket.clone(),
            allowed_uids: allowed_uids.unwrap_or_else(|| vec![current_uid()]),
            caddy_admin_socket: caddy.socket.clone(),
            docker_socket: docker.socket.clone(),
            io_timeout: Duration::from_secs(2),
            ..Config::default()
        };
        adjust(&mut config);
        let server = std::sync::Arc::new(Server::new(config));
        let listener = server.bind().unwrap();
        let watcher = Arc::clone(&server);
        thread::spawn(move || watcher.watch_firewall());
        let watcher = Arc::clone(&server);
        thread::spawn(move || watcher.watch_ssh());
        thread::spawn(move || server.serve(&listener));
        Harness {
            dir,
            helper_socket,
            caddy,
            docker,
        }
    }

    /// Where the helper looks for build contexts.
    pub fn build_dir(&self) -> PathBuf {
        self.dir.path().join("builds")
    }

    /// Writes a build context the way the panel would.
    pub fn write_context(&self, app: &str, build: u64, bytes: &[u8]) -> PathBuf {
        let dir = self.build_dir().join(app);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(format!("{build}.tar"));
        std::fs::write(&path, bytes).unwrap();
        path
    }

    /// Leaves an upload for the helper the way the panel would.
    pub fn write_upload(&self, upload: u64, bytes: &[u8]) -> PathBuf {
        let path = self
            .dir
            .path()
            .join("uploads")
            .join(format!("{upload}.bin"));
        std::fs::write(&path, bytes).unwrap();
        path
    }

    pub fn connect(&self) -> UnixStream {
        let s = UnixStream::connect(&self.helper_socket).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        s
    }

    /// Sends one request and returns the response, or `None` if the helper
    /// closed the connection without answering.
    pub fn call(&self, req: &Request) -> Option<Response> {
        self.call_raw(&encode_frame(req).unwrap())
    }

    /// Like [`Harness::call`], for operations that may take longer than
    /// the usual five seconds, such as real builds.
    pub fn call_with_timeout(&self, req: &Request, timeout: Duration) -> Option<Response> {
        let mut s = self.connect();
        s.set_read_timeout(Some(timeout)).unwrap();
        s.write_all(&encode_frame(req).unwrap()).ok()?;
        read_response(&mut s)
    }

    /// Sends raw bytes (for malformed-input tests).
    pub fn call_raw(&self, bytes: &[u8]) -> Option<Response> {
        let mut s = self.connect();
        // A rejected peer may see the connection closed before its write
        // finishes (broken pipe). That is the same outcome as no answer, and
        // any answer already sent is still read below.
        let _ = s.write_all(bytes);
        read_response(&mut s)
    }
}

pub fn read_response(s: &mut UnixStream) -> Option<Response> {
    let mut header = [0u8; FRAME_HEADER_LEN];
    if s.read_exact(&mut header).is_err() {
        return None;
    }
    let len = decode_len(header).unwrap();
    let mut body = vec![0u8; len];
    s.read_exact(&mut body).unwrap();
    Some(decode_response(&body).unwrap())
}

pub fn current_uid() -> u32 {
    rustix::process::getuid().as_raw()
}

pub fn current_gid() -> u32 {
    rustix::process::getgid().as_raw()
}
