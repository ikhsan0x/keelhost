//! In-memory stand-in for the Docker Engine API endpoints the helper uses:
//! image pull and inspect, networks, and container create/inspect/start/
//! delete. It stores the create body and reports it back on inspect, so the
//! helper's read-back verification sees what it asked for, unless a test
//! sets `tamper` to simulate a daemon that ignored part of the request.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;

use serde_json::{Value, json};

use crate::{Seen, read_http_request};

/// Digest the fake reports for every pulled image.
pub const FAKE_DIGEST: &str =
    "sha256:1111111111111111111111111111111111111111111111111111111111111111";

#[derive(Debug, Default)]
pub struct DockerState {
    /// Network name -> labels.
    pub networks: BTreeMap<String, Value>,
    /// Container name -> (create body, running).
    pub containers: BTreeMap<String, (Value, bool)>,
    /// Images that were pulled (`repo:tag` or `repo@digest`).
    pub pulled: Vec<String>,
    /// Applied to `HostConfig` on inspect, simulating a misbehaving daemon.
    pub tamper: Option<(String, Value)>,
    /// Pull answers 200 with this error inside the progress stream.
    pub pull_error: Option<String>,
    /// Built image tag -> image inspect answer.
    pub built: BTreeMap<String, Value>,
    /// Build answers 200 with this error inside the output stream.
    pub build_error: Option<String>,
    /// Built images lose their labels, simulating a Dockerfile that
    /// cleared them or a daemon that ignored the `labels` option.
    pub build_drops_labels: bool,
    /// Container name -> its log as (stream number, entry). An entry is at
    /// most 127 bytes, so the frame header stays valid UTF-8.
    pub logs: BTreeMap<String, Vec<(u8, String)>>,
    /// A started container that has a command of its own (a task) ends at
    /// once with this exit code; `None` leaves it running until stopped.
    pub task_exit: Option<i32>,
    /// Container name -> exit code, for containers that ended.
    pub exited: BTreeMap<String, i32>,
    /// Health of a running container that has a health check.
    pub health: Option<&'static str>,
    /// What an exec writes to standard output, and its exit code. The
    /// stream breaks off in the middle if the code is `None`.
    pub exec: (Vec<u8>, Option<i64>),
    /// Containers that are paused. They still count as running.
    pub paused: BTreeSet<String>,
    /// The daemon refuses to pause this container.
    pub pause_fails: Option<String>,
    /// How many times it fails to resume a container before it works.
    pub unpause_fails: u32,
    /// How long a build takes.
    pub build_delay: Option<std::time::Duration>,
    /// What `/system/df` lists. Removing the last name of an image removes
    /// it from here.
    pub images: Vec<Value>,
}

/// Image id the fake gives every build.
pub const FAKE_BUILD_ID: &str =
    "sha256:2222222222222222222222222222222222222222222222222222222222222222";

/// Id the fake gives every exec.
const FAKE_EXEC_ID: &str = "e4ec";

#[derive(Debug, Clone)]
pub struct FakeDocker {
    pub state: Arc<Mutex<DockerState>>,
    pub seen: Arc<Mutex<Vec<Seen>>>,
    pub socket: PathBuf,
}

impl FakeDocker {
    pub fn start(dir: &Path) -> Self {
        let socket = dir.join("docker.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let fake = FakeDocker {
            state: Arc::new(Mutex::new(DockerState::default())),
            seen: Arc::new(Mutex::new(Vec::new())),
            socket,
        };
        let worker = fake.clone();
        thread::spawn(move || {
            for stream in listener.incoming() {
                // One thread per connection, like the daemon: a slow build
                // must not hold up other requests.
                let worker = worker.clone();
                let stream = stream.unwrap();
                thread::spawn(move || worker.handle(stream));
            }
        });
        fake
    }

    fn handle(&self, mut stream: UnixStream) {
        let seen = read_http_request(&stream);
        self.seen.lock().unwrap().push(seen.clone());
        if seen.path == format!("/v1.44/exec/{FAKE_EXEC_ID}/start") {
            return self.exec_stream(&mut stream);
        }
        let (status, out) = self.respond(&seen.method, &seen.path, &seen.body);
        let resp = format!(
            "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{out}",
            out.len()
        );
        stream.write_all(resp.as_bytes()).unwrap();
    }

    /// Like the daemon: no length, the output ends with the connection.
    fn exec_stream(&self, stream: &mut UnixStream) {
        let (out, code) = self.state.lock().unwrap().exec.clone();
        let mut resp =
            b"HTTP/1.1 200 OK\r\nContent-Type: application/vnd.docker.raw-stream\r\n\r\n".to_vec();
        for (kind, data) in [(2u8, b"note".as_slice()), (1, &out)] {
            resp.extend([kind, 0, 0, 0]);
            resp.extend(u32::try_from(data.len()).unwrap().to_be_bytes());
            resp.extend(data);
        }
        if code.is_none() {
            resp.pop();
        }
        stream.write_all(&resp).unwrap();
    }

    fn respond(&self, method: &str, path: &str, body: &str) -> (u16, String) {
        let Some(path) = path.strip_prefix("/v1.44") else {
            return (400, msg("bad API version"));
        };
        let (route, query) = path.split_once('?').unwrap_or((path, ""));
        if method == "POST" && route == "/build" {
            return self.build(query);
        }
        let mut st = self.state.lock().unwrap();
        match (method, route) {
            ("POST", "/images/create") => {
                if let Some(e) = &st.pull_error {
                    let line = json!({"errorDetail": {"message": e}, "error": e});
                    return (200, format!("{{\"status\":\"Pulling\"}}\n{line}\n"));
                }
                let from = param(query, "fromImage");
                let tag = param(query, "tag");
                let sep = if tag.starts_with("sha256:") { "@" } else { ":" };
                st.pulled.push(format!("{from}{sep}{tag}"));
                (200, "{\"status\":\"Downloaded newer image\"}\n".into())
            }
            ("GET", r) if r.starts_with("/images/keelhost.invalid/") && r.ends_with("/json") => {
                let tag = &r["/images/".len()..r.len() - "/json".len()];
                match st.built.get(tag) {
                    Some(info) => (200, info.to_string()),
                    None => (404, msg("No such image")),
                }
            }
            ("GET", r) if r.starts_with("/images/") && r.ends_with("/json") => {
                let reference = &r["/images/".len()..r.len() - "/json".len()];
                let repo = reference
                    .split_once('@')
                    .map(|(r, _)| r)
                    .unwrap_or_else(|| reference.rsplit_once(':').map_or(reference, |(r, _)| r));
                (
                    200,
                    json!({"RepoDigests": [format!("{repo}@{FAKE_DIGEST}")]}).to_string(),
                )
            }
            ("GET", r) if r.starts_with("/networks/") => {
                match st.networks.get(&r["/networks/".len()..]) {
                    Some(labels) => (200, json!({"Labels": labels}).to_string()),
                    None => (404, msg("network not found")),
                }
            }
            ("POST", "/networks/create") => {
                let v: Value = serde_json::from_str(body).unwrap();
                let name = v["Name"].as_str().unwrap().to_owned();
                st.networks.insert(name, v["Labels"].clone());
                (201, json!({"Id": "net1"}).to_string())
            }
            ("POST", "/containers/create") => {
                let name = param(query, "name");
                if st.containers.contains_key(&name) {
                    return (409, msg("Conflict. The container name is already in use"));
                }
                st.containers
                    .insert(name, (serde_json::from_str(body).unwrap(), false));
                (201, json!({"Id": "c0ffee", "Warnings": []}).to_string())
            }
            ("GET", "/containers/json") => {
                let wants_managed = query.contains("keelhost.managed%3Dtrue");
                let list: Vec<Value> = st
                    .containers
                    .iter()
                    .filter(|(_, (create, _))| {
                        !wants_managed || create["Labels"]["keelhost.managed"] == "true"
                    })
                    .map(|(name, (create, running))| {
                        json!({
                            "Names": [format!("/{name}")],
                            "Labels": create["Labels"].clone(),
                            "ImageID": image_id(create),
                            "Mounts": create["HostConfig"]["Mounts"].clone(),
                            "State": match running {
                                true if st.paused.contains(name) => "paused",
                                true => "running",
                                false => "created",
                            },
                        })
                    })
                    .collect();
                (200, Value::Array(list).to_string())
            }
            ("GET", "/system/df") => {
                let size = |i: &Value| i["Size"].as_u64().unwrap_or(0);
                let total: u64 = st.images.iter().map(size).sum();
                let answer = json!({ "LayersSize": total, "Images": st.images });
                (200, answer.to_string())
            }
            ("DELETE", r) if r.starts_with("/images/") => {
                assert_eq!(query, "force=false", "Docker's own checks stay on");
                remove_image(&mut st, &r["/images/".len()..])
            }
            ("GET", r) if r == format!("/exec/{FAKE_EXEC_ID}/json") => {
                let info = json!({"Running": false, "ExitCode": st.exec.1});
                (200, info.to_string())
            }
            (m, r) if r.starts_with("/containers/") => {
                let rest = &r["/containers/".len()..];
                let (name, action) = rest.split_once('/').unwrap_or((rest, ""));
                let tamper = st.tamper.clone();
                let task_exit = st.task_exit;
                let health = st.health;
                let exited = st.exited.get(name).copied();
                let paused = st.paused.contains(name);
                if m == "POST" && matches!(action, "pause" | "unpause") {
                    return pause(&mut st, name, action == "pause");
                }
                let log = st.logs.get(name).cloned().unwrap_or_default();
                let Some(entry) = st.containers.get_mut(name) else {
                    return (404, msg("No such container"));
                };
                match (m, action) {
                    ("GET", "json") => (200, inspect(entry, tamper, exited, health, paused)),
                    ("POST", "exec") => (201, json!({"Id": FAKE_EXEC_ID}).to_string()),
                    ("GET", "stats") => (200, fake_stats(&entry.0).to_string()),
                    ("GET", "logs") => {
                        let skip = log
                            .len()
                            .saturating_sub(param(query, "tail").parse().unwrap());
                        let frames = log[skip..].iter().map(|(stream, entry)| {
                            let (s, len) = (char::from(*stream), char::from(entry.len() as u8));
                            assert!(len.is_ascii());
                            format!("{s}\0\0\0\0\0\0{len}{entry}")
                        });
                        (200, frames.collect())
                    }
                    ("POST", "start" | "stop") => {
                        let run = action == "start";
                        let status = if entry.1 == run { 304 } else { 204 };
                        let is_task = entry.0.get("Entrypoint").is_some();
                        entry.1 = run && !(is_task && task_exit.is_some());
                        let code = if run { task_exit } else { Some(143) };
                        if let (true, Some(code)) = (is_task, code) {
                            st.exited.insert(name.to_owned(), code);
                        }
                        (status, String::new())
                    }
                    ("DELETE", "") => {
                        st.containers.remove(name);
                        st.exited.remove(name);
                        (204, String::new())
                    }
                    _ => (400, msg("unsupported in fake")),
                }
            }
            _ => (400, msg("unsupported in fake")),
        }
    }

    /// `POST /build`: records nothing beyond the request itself, answers
    /// with an output stream and remembers the image under its tag.
    fn build(&self, query: &str) -> (u16, String) {
        let delay = self.state.lock().unwrap().build_delay;
        if let Some(d) = delay {
            thread::sleep(d);
        }
        let mut st = self.state.lock().unwrap();
        let mut out = String::new();
        for line in ["Step 1/2 : FROM nginx", "Step 2/2 : COPY . /srv"] {
            out.push_str(&json!({ "stream": format!("{line}\n") }).to_string());
            out.push('\n');
        }
        if let Some(e) = &st.build_error {
            out.push_str(&json!({"errorDetail": {"message": e}, "error": e}).to_string());
            out.push('\n');
            return (200, out);
        }
        let tag = decode(&param(query, "t"));
        let labels: Value = if st.build_drops_labels {
            json!({})
        } else {
            serde_json::from_str(&decode(&param(query, "labels"))).unwrap()
        };
        st.built.insert(
            tag,
            json!({ "Id": FAKE_BUILD_ID, "Config": { "Labels": labels } }),
        );
        out.push_str(&json!({"aux": {"ID": FAKE_BUILD_ID}}).to_string());
        out.push('\n');
        (200, out)
    }

    pub fn requests(&self) -> Vec<Seen> {
        self.seen.lock().unwrap().clone()
    }

    /// Inserts a running container with the given labels, as if someone
    /// other than the helper had created it.
    pub fn add_labelled_container(&self, name: &str, labels: Value) {
        self.state.lock().unwrap().containers.insert(
            name.to_owned(),
            (json!({"Labels": labels, "HostConfig": {}}), true),
        );
    }

    /// Inserts a container the helper did not create (no Keelhost labels).
    pub fn add_foreign_container(&self, name: &str) {
        self.state.lock().unwrap().containers.insert(
            name.to_owned(),
            (json!({"Labels": {}, "HostConfig": {}}), true),
        );
    }
}

/// Like the daemon: the resolved id of the image a container runs.
fn image_id(create: &Value) -> String {
    match create["Image"].as_str() {
        Some(i) if i.starts_with("sha256:") => i.to_owned(),
        _ => FAKE_DIGEST.to_owned(),
    }
}

fn remove_image(st: &mut DockerState, reference: &str) -> (u16, String) {
    let named = |i: &Value| {
        let has = |key: &str| {
            let list = i[key].as_array();
            list.is_some_and(|l| l.iter().any(|n| n == reference))
        };
        i["Id"] == reference || has("RepoTags") || has("RepoDigests")
    };
    let Some(at) = st.images.iter().position(named) else {
        return (404, msg("No such image"));
    };
    let id = st.images[at]["Id"].as_str().unwrap().to_owned();
    if st.containers.values().any(|(c, _)| image_id(c) == id) {
        return (409, msg("conflict: unable to remove repository reference"));
    }
    if let Some(tags) = st.images[at]["RepoTags"].as_array_mut() {
        tags.retain(|t| t != reference);
        if !tags.is_empty() {
            return (200, json!([{ "Untagged": reference }]).to_string());
        }
    }
    st.images.remove(at);
    (200, json!([{ "Deleted": id }]).to_string())
}

fn inspect(
    entry: &(Value, bool),
    tamper: Option<(String, Value)>,
    exited: Option<i32>,
    health: Option<&str>,
    paused: bool,
) -> String {
    let (create, running) = entry;
    let mut host_config = create["HostConfig"].clone();
    if let Some((k, v)) = tamper {
        host_config[k] = v;
    }
    let id = image_id(create);
    json!({
        "Image": id,
        "Config": { "Labels": create["Labels"].clone(), "Image": create["Image"].clone(), "Env": create["Env"].clone() },
        "HostConfig": host_config,
        "State": {
            "Paused": paused,
            "Status": match (running, exited) {
                (true, _) if paused => "paused",
                (true, _) => "running",
                (false, Some(_)) => "exited",
                (false, None) => "created",
            },
            "Health": health.filter(|_| *running && create.get("Healthcheck").is_some())
                .map(|h| json!({ "Status": h })),
            "ExitCode": exited.unwrap_or(0),
            "OOMKilled": false
        },
        "RestartCount": 0
    })
    .to_string()
}

fn pause(st: &mut DockerState, name: &str, on: bool) -> (u16, String) {
    match st.containers.get(name) {
        None => return (404, msg("No such container")),
        Some((_, false)) => return (409, msg("Container is not running")),
        Some(_) => {}
    }
    if on && st.pause_fails.as_deref() == Some(name) {
        return (500, msg("cannot pause"));
    }
    if !on && st.unpause_fails > 0 {
        st.unpause_fails -= 1;
        return (500, msg("cannot resume"));
    }
    let changed = if on {
        st.paused.insert(name.to_owned())
    } else {
        st.paused.remove(name)
    };
    if changed {
        (204, String::new())
    } else {
        (409, msg("Container is already in that state"))
    }
}

/// Stats derived from the create body, so tests can predict them.
fn fake_stats(create: &Value) -> Value {
    let limit = create["HostConfig"]["Memory"].as_u64().unwrap_or(0);
    json!({
        "cpu_stats": {"cpu_usage": {"total_usage": 2_000_000_000_u64}},
        "memory_stats": {"usage": 30 * 1024 * 1024, "limit": limit, "stats": {"inactive_file": 10 * 1024 * 1024}},
        "networks": {"eth0": {"rx_bytes": 1000, "tx_bytes": 2000}},
        "blkio_stats": {"io_service_bytes_recursive": [{"op": "read", "value": 4096}]},
        "pids_stats": {"current": 3}
    })
}

/// Percent-decoding for query values.
pub fn decode(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap();
            out.push(u8::from_str_radix(hex, 16).unwrap());
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).unwrap()
}

fn msg(m: &str) -> String {
    json!({ "message": m }).to_string()
}

fn param(query: &str, key: &str) -> String {
    query
        .split('&')
        .filter_map(|kv| kv.split_once('='))
        .find(|(k, _)| *k == key)
        .map(|(_, v)| v.to_owned())
        .unwrap_or_default()
}
