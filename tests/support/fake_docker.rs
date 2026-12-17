//! In-memory stand-in for the Docker Engine API endpoints the helper uses:
//! image pull and inspect, networks, and container create/inspect/start/
//! delete. It stores the create body and reports it back on inspect, so the
//! helper's read-back verification sees what it asked for, unless a test
//! sets `tamper` to simulate a daemon that ignored part of the request.

use std::collections::BTreeMap;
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
}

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
                worker.handle(stream.unwrap());
            }
        });
        fake
    }

    fn handle(&self, mut stream: UnixStream) {
        let seen = read_http_request(&stream);
        self.seen.lock().unwrap().push(seen.clone());
        let (status, out) = self.respond(&seen.method, &seen.path, &seen.body);
        let resp = format!(
            "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{out}",
            out.len()
        );
        stream.write_all(resp.as_bytes()).unwrap();
    }

    fn respond(&self, method: &str, path: &str, body: &str) -> (u16, String) {
        let Some(path) = path.strip_prefix("/v1.44") else {
            return (400, msg("bad API version"));
        };
        let (route, query) = path.split_once('?').unwrap_or((path, ""));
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
                            "State": if *running { "running" } else { "created" },
                        })
                    })
                    .collect();
                (200, Value::Array(list).to_string())
            }
            (m, r) if r.starts_with("/containers/") => {
                let rest = &r["/containers/".len()..];
                let (name, action) = rest.split_once('/').unwrap_or((rest, ""));
                let tamper = st.tamper.clone();
                let Some(entry) = st.containers.get_mut(name) else {
                    return (404, msg("No such container"));
                };
                match (m, action) {
                    ("GET", "json") => (200, inspect(entry, tamper)),
                    ("GET", "stats") => (200, fake_stats(&entry.0).to_string()),
                    ("POST", "start") => {
                        entry.1 = true;
                        (204, String::new())
                    }
                    ("DELETE", "") => {
                        st.containers.remove(name);
                        (204, String::new())
                    }
                    _ => (400, msg("unsupported in fake")),
                }
            }
            _ => (400, msg("unsupported in fake")),
        }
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

fn inspect(entry: &(Value, bool), tamper: Option<(String, Value)>) -> String {
    let (create, running) = entry;
    let mut host_config = create["HostConfig"].clone();
    if let Some((k, v)) = tamper {
        host_config[k] = v;
    }
    json!({
        "Config": { "Labels": create["Labels"].clone(), "Image": create["Image"].clone() },
        "HostConfig": host_config,
        "State": { "Status": if *running { "running" } else { "created" }, "OOMKilled": false },
        "RestartCount": 0
    })
    .to_string()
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
