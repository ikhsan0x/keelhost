//! Docker Engine API over `/run/docker.sock`. Only the helper opens that
//! socket; the panel, AI and app containers never do.
//!
//! Every container the helper creates gets the P0 isolation defaults:
//! its own bridge network, a port published on 127.0.0.1 only, all
//! capabilities dropped, `no-new-privileges`, a read-only root filesystem,
//! a small `/tmp` tmpfs, memory/CPU/pids limits and a bounded log. The
//! request has no field that could change any of that, and the created
//! container is read back and checked before it is started.

use std::path::{Path, PathBuf};
use std::time::Duration;

use kh_protocol::{AppName, ContainerState, ImageDigest, ImageRef, RunApp};
use serde_json::{Value, json};

use crate::http1::{self, HttpError};
use crate::invariants::{MANAGED_LABEL, container_name, network_name};

/// Engine API version. Docker 25+ supports it; Docker 29 dropped older ones.
pub const API_VERSION: &str = "v1.44";

/// Image pulls stream progress; cap how much of it the helper buffers.
pub const MAX_PULL_STREAM_BYTES: u64 = 32 * 1024 * 1024;

const APP_LABEL: &str = "keelhost.app";
const DEPLOYMENT_LABEL: &str = "keelhost.deployment";

#[derive(Debug)]
pub enum DockerError {
    Http(HttpError),
    Status { status: u16, message: String },
    BadJson(String),
    PullFailed(String),
    Conflict(String),
    NotManaged(String),
    VerifyFailed(String),
}

impl std::fmt::Display for DockerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DockerError::Http(e) => write!(f, "Docker API: {e}"),
            DockerError::Status { status, message } => {
                write!(f, "Docker returned {status}: {message}")
            }
            DockerError::BadJson(m) => write!(f, "unexpected JSON from Docker: {m}"),
            DockerError::PullFailed(m) => write!(f, "image pull failed: {m}"),
            DockerError::Conflict(m) => write!(f, "{m}"),
            DockerError::NotManaged(m) => write!(f, "{m} is not managed by Keelhost"),
            DockerError::VerifyFailed(m) => write!(f, "container verification failed: {m}"),
        }
    }
}

impl std::error::Error for DockerError {}

impl From<HttpError> for DockerError {
    fn from(e: HttpError) -> Self {
        DockerError::Http(e)
    }
}

#[derive(Debug, Clone)]
pub struct DockerApi {
    socket: PathBuf,
    timeout: Duration,
    pull_timeout: Duration,
}

/// Docker error bodies are `{"message": "..."}`; keep them short.
fn error_message(body: &[u8]) -> String {
    let msg = serde_json::from_slice::<Value>(body)
        .ok()
        .and_then(|v| v.get("message").and_then(Value::as_str).map(str::to_owned))
        .unwrap_or_else(|| String::from_utf8_lossy(body).into_owned());
    msg.chars().take(300).collect()
}

/// Docker Hub names appear with and without `docker.io/` and `library/`.
fn normalize_repo(name: &str) -> &str {
    let name = name.strip_prefix("docker.io/").unwrap_or(name);
    name.strip_prefix("library/").unwrap_or(name)
}

impl DockerApi {
    pub fn new(socket: impl AsRef<Path>, timeout: Duration, pull_timeout: Duration) -> Self {
        Self {
            socket: socket.as_ref().to_path_buf(),
            timeout,
            pull_timeout,
        }
    }

    fn raw(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
        timeout: Duration,
        max: u64,
    ) -> Result<http1::HttpResponse, DockerError> {
        let bytes = body.map(|b| b.to_string().into_bytes());
        let path = format!("/{API_VERSION}{path}");
        Ok(http1::request_limited(
            &self.socket,
            method,
            &path,
            bytes.as_deref(),
            timeout,
            max,
        )?)
    }

    /// Request that must succeed; returns the parsed body (Null if empty).
    fn call(&self, method: &str, path: &str, body: Option<&Value>) -> Result<Value, DockerError> {
        let resp = self.raw(method, path, body, self.timeout, http1::MAX_RESPONSE_BYTES)?;
        if !resp.is_success() && resp.status != 304 {
            return Err(DockerError::Status {
                status: resp.status,
                message: error_message(&resp.body),
            });
        }
        parse_json(&resp.body)
    }

    /// GET that maps 404 to `None`.
    fn get_optional(&self, path: &str) -> Result<Option<Value>, DockerError> {
        let resp = self.raw("GET", path, None, self.timeout, http1::MAX_RESPONSE_BYTES)?;
        match resp.status {
            404 => Ok(None),
            s if (200..300).contains(&s) => parse_json(&resp.body).map(Some),
            status => Err(DockerError::Status {
                status,
                message: error_message(&resp.body),
            }),
        }
    }

    /// Pulls `image` and returns the content digest it resolved to.
    pub fn pull_image(&self, image: &ImageRef) -> Result<ImageDigest, DockerError> {
        let tag = match (image.digest(), image.tag()) {
            (Some(d), _) => d.as_str().to_owned(),
            (None, Some(t)) => t.to_owned(),
            (None, None) => "latest".to_owned(),
        };
        let path = format!(
            "/images/create?fromImage={}&tag={}",
            image.repository(),
            tag
        );
        let resp = self.raw(
            "POST",
            &path,
            None,
            self.pull_timeout,
            MAX_PULL_STREAM_BYTES,
        )?;
        if !resp.is_success() {
            return Err(DockerError::PullFailed(error_message(&resp.body)));
        }
        if let Some(err) = pull_stream_error(&resp.body) {
            return Err(DockerError::PullFailed(err));
        }

        let reference = match image.digest() {
            Some(d) => format!("{}@{}", image.repository(), d.as_str()),
            None => format!("{}:{tag}", image.repository()),
        };
        let info = self.call("GET", &format!("/images/{reference}/json"), None)?;
        resolve_digest(&info, image)
    }

    /// Creates `kh-net-<app>` if missing. Returns (name, created).
    pub fn ensure_network(&self, app: &AppName) -> Result<(String, bool), DockerError> {
        let name = network_name(app);
        if let Some(existing) = self.get_optional(&format!("/networks/{name}"))? {
            check_managed(&existing, app, &name)?;
            return Ok((name, false));
        }
        let body = json!({
            "Name": name,
            "Driver": "bridge",
            "Internal": false,
            "Attachable": false,
            "EnableIPv6": false,
            "Labels": { MANAGED_LABEL: "true", APP_LABEL: app.as_str() },
        });
        self.call("POST", "/networks/create", Some(&body))?;
        Ok((name, true))
    }

    /// Creates, verifies and starts one deployment's container.
    /// Returns (container name, container id).
    pub fn run_app(&self, req: &RunApp) -> Result<(String, String), DockerError> {
        let name = container_name(&req.app, req.deployment);
        let body = container_config(req);
        let resp = self.raw(
            "POST",
            &format!("/containers/create?name={name}"),
            Some(&body),
            self.timeout,
            http1::MAX_RESPONSE_BYTES,
        )?;
        match resp.status {
            201 => {}
            409 => {
                return Err(DockerError::Conflict(format!(
                    "container {name} already exists"
                )));
            }
            status => {
                return Err(DockerError::Status {
                    status,
                    message: error_message(&resp.body),
                });
            }
        }
        let id = parse_json(&resp.body)?
            .get("Id")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| DockerError::BadJson("create response has no Id".into()))?;

        let started = self
            .call("GET", &format!("/containers/{name}/json"), None)
            .and_then(|info| verify_container(&info, req))
            .and_then(|()| self.call("POST", &format!("/containers/{name}/start"), None));
        if let Err(e) = started {
            // Never leave a half-made container behind.
            let _ = self.raw(
                "DELETE",
                &format!("/containers/{name}?force=true"),
                None,
                self.timeout,
                http1::MAX_RESPONSE_BYTES,
            );
            return Err(e);
        }
        Ok((name, id))
    }

    /// Force-removes one deployment's container. Volumes are never removed.
    pub fn remove_app_container(
        &self,
        app: &AppName,
        deployment: u64,
    ) -> Result<bool, DockerError> {
        let name = container_name(app, deployment);
        let Some(info) = self.get_optional(&format!("/containers/{name}/json"))? else {
            return Ok(false);
        };
        check_managed(info.get("Config").unwrap_or(&Value::Null), app, &name)?;
        let resp = self.raw(
            "DELETE",
            &format!("/containers/{name}?force=true&v=false"),
            None,
            self.timeout,
            http1::MAX_RESPONSE_BYTES,
        )?;
        match resp.status {
            204 | 200 => Ok(true),
            404 => Ok(false),
            status => Err(DockerError::Status {
                status,
                message: error_message(&resp.body),
            }),
        }
    }

    /// Returns (state, restart count, OOM-killed).
    pub fn app_status(
        &self,
        app: &AppName,
        deployment: u64,
    ) -> Result<(ContainerState, u32, bool), DockerError> {
        let name = container_name(app, deployment);
        let Some(info) = self.get_optional(&format!("/containers/{name}/json"))? else {
            return Ok((ContainerState::Missing, 0, false));
        };
        check_managed(info.get("Config").unwrap_or(&Value::Null), app, &name)?;
        Ok(parse_status(&info))
    }
}

fn parse_json(body: &[u8]) -> Result<Value, DockerError> {
    if body.iter().all(u8::is_ascii_whitespace) {
        return Ok(Value::Null);
    }
    serde_json::from_slice(body).map_err(|e| DockerError::BadJson(e.to_string()))
}

/// `Labels` must say the object is ours and belongs to `app`.
fn check_managed(obj: &Value, app: &AppName, name: &str) -> Result<(), DockerError> {
    let labels = obj.get("Labels");
    let label = |k: &str| labels.and_then(|l| l.get(k)).and_then(Value::as_str);
    if label(MANAGED_LABEL) == Some("true") && label(APP_LABEL) == Some(app.as_str()) {
        Ok(())
    } else {
        Err(DockerError::NotManaged(name.to_owned()))
    }
}

/// The pull endpoint answers 200 and then reports failures inside the
/// progress stream, one JSON object per line.
pub fn pull_stream_error(body: &[u8]) -> Option<String> {
    for line in body.split(|b| *b == b'\n') {
        let Ok(v) = serde_json::from_slice::<Value>(line.trim_ascii()) else {
            continue;
        };
        let msg = v
            .get("errorDetail")
            .and_then(|d| d.get("message"))
            .or_else(|| v.get("error"))
            .and_then(Value::as_str);
        if let Some(m) = msg {
            return Some(m.chars().take(300).collect());
        }
    }
    None
}

/// Finds the digest of the pulled image in an image-inspect response.
pub fn resolve_digest(info: &Value, image: &ImageRef) -> Result<ImageDigest, DockerError> {
    let want_repo = normalize_repo(image.repository());
    let digests = info
        .get("RepoDigests")
        .and_then(Value::as_array)
        .ok_or_else(|| DockerError::BadJson("image has no RepoDigests".into()))?;
    for entry in digests.iter().filter_map(Value::as_str) {
        let Some((repo, digest)) = entry.split_once('@') else {
            continue;
        };
        if normalize_repo(repo) != want_repo {
            continue;
        }
        let Ok(digest) = ImageDigest::parse(digest) else {
            continue;
        };
        match image.digest() {
            Some(pinned) if *pinned != digest => continue,
            _ => return Ok(digest),
        }
    }
    Err(DockerError::VerifyFailed(format!(
        "no digest for {} after pull",
        image.repository()
    )))
}

/// The container definition. Everything security-relevant is fixed here.
pub fn container_config(req: &RunApp) -> Value {
    let port_key = format!("{}/tcp", req.container_port);
    let env: Vec<String> = req
        .env
        .iter()
        .map(|e| format!("{}={}", e.name.as_str(), e.value.expose()))
        .collect();
    let memory = i64::from(req.limits.memory_mib) * 1024 * 1024;
    let nano_cpus = i64::from(req.limits.cpu_millis) * 1_000_000;
    let network = network_name(&req.app);
    json!({
        "Image": req.image.as_str(),
        "Env": env,
        "ExposedPorts": { &port_key: {} },
        "Labels": {
            MANAGED_LABEL: "true",
            APP_LABEL: req.app.as_str(),
            DEPLOYMENT_LABEL: req.deployment.to_string(),
        },
        "HostConfig": {
            "NetworkMode": &network,
            "PortBindings": { &port_key: [{ "HostIp": "127.0.0.1", "HostPort": req.host_port.to_string() }] },
            "PublishAllPorts": false,
            "Privileged": false,
            "CapDrop": ["ALL"],
            "CapAdd": [],
            "SecurityOpt": ["no-new-privileges:true"],
            "ReadonlyRootfs": true,
            "Tmpfs": { "/tmp": "rw,noexec,nosuid,nodev,size=64m" },
            "Binds": [],
            "Memory": memory,
            "MemorySwap": memory,
            "NanoCpus": nano_cpus,
            "PidsLimit": req.limits.pids,
            "IpcMode": "private",
            "Init": true,
            "LogConfig": { "Type": "local", "Config": { "max-size": "10m", "max-file": "3" } },
            "RestartPolicy": { "Name": "unless-stopped" },
        },
        "NetworkingConfig": {
            "EndpointsConfig": { &network: { "Aliases": [format!("kh-app-{}", req.app.as_str())] } }
        },
    })
}

/// Reads the created container back and checks the settings that matter,
/// in case the daemon's defaults or a future API change altered them.
pub fn verify_container(info: &Value, req: &RunApp) -> Result<(), DockerError> {
    let fail = |m: &str| Err(DockerError::VerifyFailed(m.to_owned()));
    let hc = info.get("HostConfig").unwrap_or(&Value::Null);
    if hc.get("Privileged").and_then(Value::as_bool) != Some(false) {
        return fail("container is privileged");
    }
    if hc.get("ReadonlyRootfs").and_then(Value::as_bool) != Some(true) {
        return fail("root filesystem is writable");
    }
    let cap_drop: Vec<&str> = hc
        .get("CapDrop")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    if !cap_drop.iter().any(|c| c.eq_ignore_ascii_case("ALL")) {
        return fail("capabilities were not dropped");
    }
    let cap_add_empty = match hc.get("CapAdd") {
        None | Some(Value::Null) => true,
        Some(Value::Array(a)) => a.is_empty(),
        _ => false,
    };
    if !cap_add_empty {
        return fail("capabilities were added");
    }
    let nnp = hc
        .get("SecurityOpt")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .any(|o| o == "no-new-privileges:true" || o == "no-new-privileges");
    if !nnp {
        return fail("no-new-privileges is not set");
    }
    if hc.get("NetworkMode").and_then(Value::as_str) != Some(network_name(&req.app).as_str()) {
        return fail("container is not on its app network");
    }
    for key in ["PidMode", "UTSMode", "UsernsMode"] {
        if hc
            .get(key)
            .and_then(Value::as_str)
            .is_some_and(|v| v == "host")
        {
            return fail("container shares a host namespace");
        }
    }
    let binds_empty = match hc.get("Binds") {
        None | Some(Value::Null) => true,
        Some(Value::Array(a)) => a.is_empty(),
        _ => false,
    };
    if !binds_empty {
        return fail("container has bind mounts");
    }
    let bindings = hc
        .get("PortBindings")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    if bindings.len() != 1 {
        return fail("unexpected port bindings");
    }
    for (_, list) in bindings {
        for b in list.as_array().into_iter().flatten() {
            let ip = b.get("HostIp").and_then(Value::as_str);
            let port = b.get("HostPort").and_then(Value::as_str);
            if ip != Some("127.0.0.1") || port != Some(req.host_port.to_string().as_str()) {
                return fail("port is published beyond 127.0.0.1");
            }
        }
    }
    let memory = hc.get("Memory").and_then(Value::as_i64).unwrap_or(0);
    if memory <= 0 || hc.get("PidsLimit").and_then(Value::as_i64).unwrap_or(0) <= 0 {
        return fail("resource limits are missing");
    }
    Ok(())
}

pub fn parse_status(info: &Value) -> (ContainerState, u32, bool) {
    let state = info.get("State").unwrap_or(&Value::Null);
    let status = match state.get("Status").and_then(Value::as_str) {
        Some("created") => ContainerState::Created,
        Some("running") => ContainerState::Running,
        Some("restarting") => ContainerState::Restarting,
        Some("paused") => ContainerState::Paused,
        Some("exited") => ContainerState::Exited,
        Some("dead") => ContainerState::Dead,
        _ => ContainerState::Other,
    };
    let restarts = info
        .get("RestartCount")
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
        .unwrap_or(u32::MAX);
    let oom = state
        .get("OOMKilled")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    (status, restarts, oom)
}

#[cfg(test)]
mod tests {
    use super::*;
    use kh_protocol::{EnvName, EnvValue, EnvVar, Limits};

    const DIGEST: &str = "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    fn run() -> RunApp {
        RunApp {
            app: AppName::parse("blog").unwrap(),
            deployment: 4,
            image: ImageRef::parse(&format!("nginx@{DIGEST}")).unwrap(),
            container_port: 8080,
            host_port: 20004,
            limits: Limits {
                memory_mib: 256,
                cpu_millis: 500,
                pids: 128,
            },
            env: vec![EnvVar {
                name: EnvName::parse("GREETING").unwrap(),
                value: EnvValue::parse("hi").unwrap(),
            }],
        }
    }

    /// What Docker reports back for `container_config(run())`.
    fn inspected() -> Value {
        let cfg = container_config(&run());
        json!({ "HostConfig": cfg["HostConfig"].clone(), "Config": { "Labels": cfg["Labels"].clone() } })
    }

    #[test]
    fn config_has_p0_hardening() {
        let c = container_config(&run());
        let hc = &c["HostConfig"];
        assert_eq!(hc["CapDrop"], json!(["ALL"]));
        assert_eq!(hc["Privileged"], json!(false));
        assert_eq!(hc["ReadonlyRootfs"], json!(true));
        assert_eq!(hc["NetworkMode"], json!("kh-net-blog"));
        assert_eq!(
            hc["PortBindings"]["8080/tcp"],
            json!([{"HostIp": "127.0.0.1", "HostPort": "20004"}])
        );
        assert_eq!(hc["Memory"], json!(256 * 1024 * 1024));
        assert_eq!(hc["MemorySwap"], hc["Memory"]);
        assert_eq!(hc["NanoCpus"], json!(500_000_000));
        assert_eq!(hc["LogConfig"]["Type"], json!("local"));
        assert_eq!(c["Env"], json!(["GREETING=hi"]));
        assert_eq!(c["Image"], json!(format!("nginx@{DIGEST}")));
    }

    #[test]
    fn verify_accepts_what_we_asked_for() {
        assert!(verify_container(&inspected(), &run()).is_ok());
    }

    #[test]
    fn verify_rejects_weakened_containers() {
        let tweaks: Vec<(&str, Value)> = vec![
            ("Privileged", json!(true)),
            ("ReadonlyRootfs", json!(false)),
            ("CapDrop", json!([])),
            ("CapAdd", json!(["SYS_ADMIN"])),
            ("SecurityOpt", json!([])),
            ("NetworkMode", json!("host")),
            ("PidMode", json!("host")),
            ("Binds", json!(["/:/host"])),
            (
                "PortBindings",
                json!({"8080/tcp": [{"HostIp": "0.0.0.0", "HostPort": "20004"}]}),
            ),
            (
                "PortBindings",
                json!({"8080/tcp": [{"HostIp": "", "HostPort": "20004"}]}),
            ),
            ("Memory", json!(0)),
        ];
        for (key, value) in tweaks {
            let mut info = inspected();
            info["HostConfig"][key] = value.clone();
            assert!(verify_container(&info, &run()).is_err(), "{key}={value}");
        }
    }

    #[test]
    fn pull_stream_errors_are_found() {
        let ok = b"{\"status\":\"Pulling from library/nginx\"}\r\n{\"status\":\"Digest: sha256:abc\"}\r\n";
        assert_eq!(pull_stream_error(ok), None);
        let bad = b"{\"status\":\"Pulling\"}\n{\"errorDetail\":{\"message\":\"manifest unknown\"},\"error\":\"manifest unknown\"}\n";
        assert_eq!(pull_stream_error(bad).as_deref(), Some("manifest unknown"));
    }

    #[test]
    fn resolves_digest_from_repo_digests() {
        let d = format!("sha256:{}", "b".repeat(64));
        let info = json!({"RepoDigests": [
            format!("other/thing@sha256:{}", "c".repeat(64)),
            format!("docker.io/library/nginx@{d}")
        ]});
        let got = resolve_digest(&info, &ImageRef::parse("nginx:1.27").unwrap()).unwrap();
        assert_eq!(got.as_str(), d);
        let pinned = ImageRef::parse(&format!("nginx@sha256:{}", "e".repeat(64))).unwrap();
        assert!(resolve_digest(&info, &pinned).is_err());
        assert!(resolve_digest(&json!({}), &ImageRef::parse("nginx").unwrap()).is_err());
    }

    #[test]
    fn status_parsing() {
        let info = json!({"State": {"Status": "running", "OOMKilled": false}, "RestartCount": 2});
        assert_eq!(parse_status(&info), (ContainerState::Running, 2, false));
    }

    #[test]
    fn managed_label_is_required() {
        let app = AppName::parse("blog").unwrap();
        let ok = json!({"Labels": {"keelhost.managed": "true", "keelhost.app": "blog"}});
        assert!(check_managed(&ok, &app, "x").is_ok());
        let other = json!({"Labels": {"keelhost.managed": "true", "keelhost.app": "shop"}});
        assert!(check_managed(&other, &app, "x").is_err());
        assert!(check_managed(&json!({}), &app, "x").is_err());
    }
}
