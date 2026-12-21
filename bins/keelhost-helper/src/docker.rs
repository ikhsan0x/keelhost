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

use kh_protocol::{
    AppName, BuildImage, ContainerSample, ContainerState, ImageDigest, ImageRef, OkDetail, RunApp,
};
use serde_json::{Value, json};

use crate::http1::{self, HttpError};
use crate::invariants::{
    CONTAINER_PREFIX, MANAGED_LABEL, check_deployment, container_name, network_name,
};

/// Engine API version. Docker 25+ supports it; Docker 29 dropped older ones.
pub const API_VERSION: &str = "v1.44";

/// Image pulls stream progress; cap how much of it the helper buffers.
pub const MAX_PULL_STREAM_BYTES: u64 = 32 * 1024 * 1024;

/// Builds stream their output; cap how much of it the helper buffers.
pub const MAX_BUILD_STREAM_BYTES: u64 = 16 * 1024 * 1024;

const APP_LABEL: &str = "keelhost.app";
const DEPLOYMENT_LABEL: &str = "keelhost.deployment";

#[derive(Debug)]
pub enum DockerError {
    Http(HttpError),
    Status {
        status: u16,
        message: String,
    },
    BadJson(String),
    PullFailed(String),
    Conflict(String),
    NotManaged(String),
    VerifyFailed(String),
    /// The build ran and failed; carries the last lines of its output.
    BuildFailed {
        message: String,
        log: Vec<String>,
    },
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
            DockerError::BuildFailed { message, log } => {
                write!(
                    f,
                    "image build failed: {message}{}{}",
                    OkDetail::BUILD_LOG_MARKER,
                    log.join("\n")
                )
            }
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
pub(crate) fn error_message(body: &[u8]) -> String {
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

    pub(crate) fn timeout(&self) -> Duration {
        self.timeout
    }

    pub(crate) fn raw(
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
    pub(crate) fn get_optional(&self, path: &str) -> Result<Option<Value>, DockerError> {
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
    /// `volume_source` is the host directory behind `req.volume`, chosen
    /// by the helper (see `volume::Volumes::bind_source`).
    pub fn run_app(
        &self,
        req: &RunApp,
        volume_source: Option<&str>,
    ) -> Result<(String, String), DockerError> {
        let name = container_name(&req.app, req.deployment);
        let body = container_config(req, volume_source);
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
            .and_then(|info| verify_container(&info, req, volume_source))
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

    /// Builds `req` from an opened, checked context and returns the
    /// pinned image name and the tail of the build output.
    ///
    /// The tag, network, limits and every other option are fixed here; the
    /// request only chooses the Dockerfile inside the context. The classic
    /// builder is used because BuildKit needs a session the helper does
    /// not speak (ADR-0010).
    pub fn build_image(
        &self,
        req: &BuildImage,
        context: &mut dyn std::io::Read,
        len: u64,
        timeout: Duration,
    ) -> Result<(ImageRef, Vec<String>), DockerError> {
        let tag = ImageRef::built_tag(&req.app, req.build);
        let path = format!("/{API_VERSION}{}", build_query(req));
        let resp = http1::request_stream(
            &self.socket,
            "POST",
            &path,
            "application/x-tar",
            context,
            len,
            timeout,
            MAX_BUILD_STREAM_BYTES,
        )?;
        let out = parse_build_stream(&resp.body);
        if !resp.is_success() {
            return Err(DockerError::BuildFailed {
                message: error_message(&resp.body),
                log: out.log,
            });
        }
        if let Some(message) = out.error {
            return Err(DockerError::BuildFailed {
                message,
                log: out.log,
            });
        }
        let info = self.call("GET", &format!("/images/{tag}/json"), None)?;
        let id = built_image_id(&info, &req.app)?;
        Ok((ImageRef::built(&req.app, &id), out.log))
    }

    /// Counters for every managed container, capped at
    /// [`ContainerSample::MAX_PER_ANSWER`]. Returns (samples, truncated).
    /// Only containers that carry the Keelhost labels and the name the
    /// helper would have given them are read; anything else is skipped.
    pub fn stats(&self) -> Result<(Vec<ContainerSample>, bool), DockerError> {
        let list = self.call("GET", MANAGED_LIST_PATH, None)?;
        let mut managed = parse_managed_list(&list);
        let truncated = managed.len() > ContainerSample::MAX_PER_ANSWER;
        managed.truncate(ContainerSample::MAX_PER_ANSWER);
        let mut out = Vec::with_capacity(managed.len());
        for m in managed {
            let name = container_name(&m.app, m.deployment);
            // The container may vanish between the list and these calls.
            let Some(info) = self.get_optional(&format!("/containers/{name}/json"))? else {
                continue;
            };
            if check_managed(info.get("Config").unwrap_or(&Value::Null), &m.app, &name).is_err() {
                continue;
            }
            let (state, restart_count, oom_killed) = parse_status(&info);
            let counters = if state == ContainerState::Running {
                match self.get_optional(&format!(
                    "/containers/{name}/stats?stream=false&one-shot=true"
                ))? {
                    Some(stats) => parse_stats(&stats),
                    None => Counters::default(),
                }
            } else {
                Counters::default()
            };
            out.push(ContainerSample {
                app: m.app,
                deployment: m.deployment,
                state,
                restart_count,
                oom_killed,
                cpu_ns: counters.cpu_ns,
                mem_bytes: counters.mem_bytes,
                mem_limit_bytes: counters.mem_limit_bytes,
                net_rx_bytes: counters.net_rx_bytes,
                net_tx_bytes: counters.net_tx_bytes,
                blk_read_bytes: counters.blk_read_bytes,
                blk_write_bytes: counters.blk_write_bytes,
                pids: counters.pids,
            });
        }
        Ok((out, truncated))
    }
}

/// `GET /containers/json?all=true` filtered on the managed label
/// (`filters={"label":["keelhost.managed=true"]}`, URL-encoded).
pub const MANAGED_LIST_PATH: &str =
    "/containers/json?all=true&filters=%7B%22label%22%3A%5B%22keelhost.managed%3Dtrue%22%5D%7D";

/// A managed container found in the list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Managed {
    pub app: AppName,
    pub deployment: u64,
}

/// Picks the containers that carry valid Keelhost labels and whose name is
/// exactly the one the helper derives from them. Sorted by name.
pub fn parse_managed_list(list: &Value) -> Vec<Managed> {
    let mut out: Vec<Managed> = list
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| {
            let labels = c.get("Labels")?;
            let label = |k: &str| labels.get(k).and_then(Value::as_str);
            if label(MANAGED_LABEL) != Some("true") {
                return None;
            }
            let app = AppName::parse(label(APP_LABEL)?).ok()?;
            let deployment: u64 = label(DEPLOYMENT_LABEL)?.parse().ok()?;
            check_deployment(deployment).ok()?;
            let want = format!("/{}", container_name(&app, deployment));
            let named = c
                .get("Names")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .any(|n| n == want);
            (named && want.starts_with(&format!("/{CONTAINER_PREFIX}")))
                .then_some(Managed { app, deployment })
        })
        .collect();
    out.sort_by(|a, b| (a.app.as_str(), a.deployment).cmp(&(b.app.as_str(), b.deployment)));
    out.dedup();
    out
}

/// Cumulative counters from one stats answer.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counters {
    pub cpu_ns: u64,
    pub mem_bytes: u64,
    pub mem_limit_bytes: u64,
    pub net_rx_bytes: u64,
    pub net_tx_bytes: u64,
    pub blk_read_bytes: u64,
    pub blk_write_bytes: u64,
    pub pids: u32,
}

/// Reads `GET /containers/{id}/stats?stream=false` output. Missing or odd
/// fields count as zero. Memory excludes the page cache the way `docker
/// stats` does (`inactive_file` on cgroup v2, `total_inactive_file` on v1).
pub fn parse_stats(v: &Value) -> Counters {
    let num = |v: Option<&Value>| v.and_then(Value::as_u64).unwrap_or(0);
    let mem = v.get("memory_stats").unwrap_or(&Value::Null);
    let usage = num(mem.get("usage"));
    let cache = mem
        .get("stats")
        .map(|s| {
            s.get("inactive_file")
                .or_else(|| s.get("total_inactive_file"))
        })
        .and_then(|c| c.and_then(Value::as_u64))
        .unwrap_or(0);
    let (mut rx, mut tx) = (0u64, 0u64);
    for (_, iface) in v
        .get("networks")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
    {
        rx = rx.saturating_add(num(iface.get("rx_bytes")));
        tx = tx.saturating_add(num(iface.get("tx_bytes")));
    }
    let (mut read, mut write) = (0u64, 0u64);
    for entry in v
        .get("blkio_stats")
        .and_then(|b| b.get("io_service_bytes_recursive"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let value = num(entry.get("value"));
        match entry
            .get("op")
            .and_then(Value::as_str)
            .map(str::to_ascii_lowercase)
            .as_deref()
        {
            Some("read") => read = read.saturating_add(value),
            Some("write") => write = write.saturating_add(value),
            _ => {}
        }
    }
    Counters {
        cpu_ns: num(v
            .get("cpu_stats")
            .and_then(|c| c.get("cpu_usage"))
            .and_then(|c| c.get("total_usage"))),
        mem_bytes: usage.saturating_sub(cache),
        mem_limit_bytes: num(mem.get("limit")),
        net_rx_bytes: rx,
        net_tx_bytes: tx,
        blk_read_bytes: read,
        blk_write_bytes: write,
        pids: u32::try_from(num(v.get("pids_stats").and_then(|p| p.get("current"))))
            .unwrap_or(u32::MAX),
    }
}

fn parse_json(body: &[u8]) -> Result<Value, DockerError> {
    if body.iter().all(u8::is_ascii_whitespace) {
        return Ok(Value::Null);
    }
    serde_json::from_slice(body).map_err(|e| DockerError::BadJson(e.to_string()))
}

/// `Labels` must say the object is ours and belongs to `app`.
pub(crate) fn check_managed(obj: &Value, app: &AppName, name: &str) -> Result<(), DockerError> {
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

/// `POST /build` query for one request. Every option is fixed here.
pub fn build_query(req: &BuildImage) -> String {
    let memory = u64::from(req.limits.memory_mib) * 1024 * 1024;
    // 100 ms period; 1000 millicores = one full period.
    let quota = u64::from(req.limits.cpu_millis) * 100;
    let labels = json!({ MANAGED_LABEL: "true", APP_LABEL: req.app.as_str() }).to_string();
    format!(
        "/build?t={}&dockerfile={}&labels={}&networkmode={}\
         &memory={memory}&memswap={memory}&cpuperiod=100000&cpuquota={quota}\
         &rm=1&forcerm=1&pull=1&q=0&version=1",
        encode(&ImageRef::built_tag(&req.app, req.build)),
        encode(req.dockerfile.as_str()),
        encode(&labels),
        encode(&network_name(&req.app)),
    )
}

/// Percent-encodes everything but RFC 3986 unreserved characters.
fn encode(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for b in raw.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// What a build output stream said.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct BuildOutput {
    /// Last lines of output, cleaned of control characters.
    pub log: Vec<String>,
    /// The first error the daemon reported, if any.
    pub error: Option<String>,
}

/// Reads the build stream: one JSON object per line, with `stream` text,
/// `error`/`errorDetail` on failure. Lines that are not JSON are ignored.
pub fn parse_build_stream(body: &[u8]) -> BuildOutput {
    let mut log: std::collections::VecDeque<String> = std::collections::VecDeque::new();
    let mut error = None;
    let mut push = |text: &str| {
        for line in text.lines() {
            let clean = clean_line(line);
            if clean.is_empty() {
                continue;
            }
            if log.len() == OkDetail::MAX_LOG_LINES {
                log.pop_front();
            }
            log.push_back(clean);
        }
    };
    for raw in body.split(|b| *b == b'\n') {
        let Ok(v) = serde_json::from_slice::<Value>(raw.trim_ascii()) else {
            continue;
        };
        if let Some(text) = v.get("stream").and_then(Value::as_str) {
            push(text);
        }
        let msg = v
            .get("errorDetail")
            .and_then(|d| d.get("message"))
            .or_else(|| v.get("error"))
            .and_then(Value::as_str);
        if let Some(m) = msg {
            push(m);
            if error.is_none() {
                error = Some(clean_line(m));
            }
        }
    }
    BuildOutput {
        log: log.into_iter().collect(),
        error,
    }
}

/// Drops control characters (including terminal escapes' ESC) and caps
/// the length, so build output is safe to store and show.
fn clean_line(line: &str) -> String {
    line.chars()
        .filter(|c| !c.is_control())
        .take(OkDetail::MAX_LOG_LINE)
        .collect::<String>()
        .trim_end()
        .to_owned()
}

/// The image id of a fresh build, checked to carry this app's labels.
pub fn built_image_id(info: &Value, app: &AppName) -> Result<ImageDigest, DockerError> {
    check_managed(
        info.get("Config").unwrap_or(&Value::Null),
        app,
        "built image",
    )?;
    let id = info
        .get("Id")
        .and_then(Value::as_str)
        .ok_or_else(|| DockerError::BadJson("image has no Id".into()))?;
    ImageDigest::parse(id).map_err(DockerError::BadJson)
}

/// What `Image` says in the create body. A local build is named by its
/// image id: `repo@digest` only works for images that came from a registry.
pub fn run_image(req: &RunApp) -> String {
    match req.image.digest() {
        Some(id) if req.image.is_built() => id.as_str().to_owned(),
        _ => req.image.as_str().to_owned(),
    }
}

/// The one bind mount a container may have: the app's volume, when the
/// request asks for it and the helper found its source.
fn volume_bind<'a>(req: &'a RunApp, source: Option<&'a str>) -> Option<(&'a str, &'a str)> {
    Some((source?, req.volume.as_ref()?.as_str()))
}

/// The container definition. Everything security-relevant is fixed here.
pub fn container_config(req: &RunApp, volume_source: Option<&str>) -> Value {
    let port_key = format!("{}/tcp", req.container_port);
    let env: Vec<String> = req
        .env
        .iter()
        .map(|e| format!("{}={}", e.name.as_str(), e.value.expose()))
        .collect();
    let memory = i64::from(req.limits.memory_mib) * 1024 * 1024;
    let nano_cpus = i64::from(req.limits.cpu_millis) * 1_000_000;
    let network = network_name(&req.app);
    let mounts: Vec<Value> = volume_bind(req, volume_source)
        .map(|(source, target)| {
            json!({
                "Type": "bind",
                "Source": source,
                "Target": target,
                "ReadOnly": false,
                "BindOptions": { "Propagation": "rprivate", "NonRecursive": true },
            })
        })
        .into_iter()
        .collect();
    json!({
        "Image": run_image(req),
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
            "Mounts": mounts,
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
pub fn verify_container(
    info: &Value,
    req: &RunApp,
    volume_source: Option<&str>,
) -> Result<(), DockerError> {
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
    if !mounts_match(hc, info, volume_bind(req, volume_source)) {
        return fail("container has mounts other than its own volume");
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
    if let Some(id) = req.image.digest().filter(|_| req.image.is_built())
        && info.get("Image").and_then(Value::as_str) != Some(id.as_str())
    {
        return fail("container does not run the built image");
    }
    Ok(())
}

/// `HostConfig.Mounts` must be exactly the expected volume (or nothing),
/// and among the mounts Docker reports, the only bind mount may be that
/// volume. Image `VOLUME`s show up as `volume` mounts and are allowed.
fn mounts_match(hc: &Value, info: &Value, want: Option<(&str, &str)>) -> bool {
    let requested: Vec<&Value> = match hc.get("Mounts") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(a)) => a.iter().collect(),
        _ => return false,
    };
    let requested_ok = match (want, requested.as_slice()) {
        (None, []) => true,
        (Some((source, target)), [m]) => {
            m.get("Type").and_then(Value::as_str) == Some("bind")
                && m.get("Source").and_then(Value::as_str) == Some(source)
                && m.get("Target").and_then(Value::as_str) == Some(target)
                && m.get("ReadOnly").and_then(Value::as_bool) != Some(true)
        }
        _ => false,
    };
    if !requested_ok {
        return false;
    }
    let actual = match info.get("Mounts") {
        None | Some(Value::Null) => return true,
        Some(Value::Array(a)) => a,
        _ => return false,
    };
    let binds: Vec<&Value> = actual
        .iter()
        .filter(|m| m.get("Type").and_then(Value::as_str) != Some("volume"))
        .collect();
    match (want, binds.as_slice()) {
        (None, []) => true,
        (Some((source, target)), [m]) => {
            m.get("Type").and_then(Value::as_str) == Some("bind")
                && m.get("Source").and_then(Value::as_str) == Some(source)
                && m.get("Destination").and_then(Value::as_str) == Some(target)
        }
        _ => false,
    }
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
    use kh_protocol::{EnvName, EnvValue, EnvVar, Limits, MountPath};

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
            volume: None,
        }
    }

    const SOURCE: &str = "/var/lib/keelhost-volumes/mnt/blog/data";

    /// What Docker reports back for `container_config(run())`.
    fn inspected() -> Value {
        let cfg = container_config(&run(), None);
        json!({ "HostConfig": cfg["HostConfig"].clone(), "Config": { "Labels": cfg["Labels"].clone() } })
    }

    #[test]
    fn config_has_p0_hardening() {
        let c = container_config(&run(), None);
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
        assert!(verify_container(&inspected(), &run(), None).is_ok());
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
            assert!(
                verify_container(&info, &run(), None).is_err(),
                "{key}={value}"
            );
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
    fn managed_list_keeps_only_well_formed_keelhost_containers() {
        let entry = |name: &str, app: &str, dep: &str| {
            json!({"Names": [format!("/{name}")], "Labels": {
                "keelhost.managed": "true", "keelhost.app": app, "keelhost.deployment": dep}})
        };
        let list = json!([
            entry("kh-app-shop-d2", "shop", "2"),
            entry("kh-app-blog-d4", "blog", "4"),
            // Name does not match the labels: someone else's container.
            entry("portainer", "blog", "5"),
            // Invalid app name and deployment numbers.
            entry("kh-app-../x-d1", "../x", "1"),
            entry("kh-app-blog-d0", "blog", "0"),
            entry("kh-app-blog-dx", "blog", "x"),
            // Reserved-free but unlabeled as managed.
            json!({"Names": ["/kh-app-blog-d9"], "Labels": {"keelhost.app": "blog", "keelhost.deployment": "9"}}),
            json!("garbage"),
        ]);
        let got = parse_managed_list(&list);
        let names: Vec<String> = got
            .iter()
            .map(|m| container_name(&m.app, m.deployment))
            .collect();
        assert_eq!(names, vec!["kh-app-blog-d4", "kh-app-shop-d2"]);
        assert!(parse_managed_list(&json!({})).is_empty());
    }

    #[test]
    fn stats_parsing_matches_docker_cli_arithmetic() {
        let v = json!({
            "cpu_stats": {"cpu_usage": {"total_usage": 123_000_000_u64}},
            "memory_stats": {"usage": 50_000_000_u64, "limit": 268_435_456_u64, "stats": {"inactive_file": 10_000_000_u64}},
            "networks": {"eth0": {"rx_bytes": 100, "tx_bytes": 200}, "eth1": {"rx_bytes": 1, "tx_bytes": 2}},
            "blkio_stats": {"io_service_bytes_recursive": [
                {"major": 8, "minor": 0, "op": "read", "value": 4096},
                {"major": 8, "minor": 0, "op": "Write", "value": 8192},
                {"major": 8, "minor": 0, "op": "total", "value": 99}
            ]},
            "pids_stats": {"current": 7}
        });
        assert_eq!(
            parse_stats(&v),
            Counters {
                cpu_ns: 123_000_000,
                mem_bytes: 40_000_000,
                mem_limit_bytes: 268_435_456,
                net_rx_bytes: 101,
                net_tx_bytes: 202,
                blk_read_bytes: 4096,
                blk_write_bytes: 8192,
                pids: 7,
            }
        );
        assert_eq!(parse_stats(&json!(null)), Counters::default());
        // Cache larger than usage never underflows.
        let odd = json!({"memory_stats": {"usage": 1, "stats": {"total_inactive_file": 5}}});
        assert_eq!(parse_stats(&odd).mem_bytes, 0);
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

    fn build_req() -> BuildImage {
        BuildImage {
            app: AppName::parse("blog").unwrap(),
            build: 12,
            dockerfile: kh_protocol::ContextPath::parse("docker/web.Dockerfile").unwrap(),
            limits: kh_protocol::BuildLimits {
                memory_mib: 512,
                cpu_millis: 1500,
            },
        }
    }

    #[test]
    fn build_query_fixes_every_option() {
        let q = build_query(&build_req());
        assert!(
            q.starts_with("/build?t=keelhost.invalid%2Fblog%3Ab12&"),
            "{q}"
        );
        for part in [
            "dockerfile=docker%2Fweb.Dockerfile",
            "networkmode=kh-net-blog",
            "memory=536870912",
            "memswap=536870912",
            "cpuperiod=100000",
            "cpuquota=150000",
            "rm=1",
            "forcerm=1",
            "pull=1",
            "version=1",
            "labels=%7B%22keelhost.app%22%3A%22blog%22%2C%22keelhost.managed%22%3A%22true%22%7D",
        ] {
            assert!(q.contains(part), "{part} missing from {q}");
        }
        for absent in [
            "remote",
            "buildargs",
            "host",
            "privileged",
            "extrahosts",
            "target",
        ] {
            assert!(!q.contains(&format!("&{absent}=")), "{absent} in {q}");
        }
        // Nothing in the query can break out of its parameter.
        assert!(!q.contains(' ') && q.matches('?').count() == 1);
    }

    #[test]
    fn build_stream_keeps_a_clean_tail_and_the_first_error() {
        let mut body = String::new();
        for i in 0..100 {
            body.push_str(&format!("{{\"stream\":\"Step {i}/100 : RUN x\\n\"}}\n"));
        }
        body.push_str("{\"stream\":\"\\u001b[31mred\\u001b[0m\\r\\n\"}\n");
        body.push_str("not json\n");
        body.push_str(
            "{\"errorDetail\":{\"message\":\"exit code 1\"},\"error\":\"exit code 1\"}\n",
        );
        body.push_str("{\"error\":\"second\"}\n");
        let out = parse_build_stream(body.as_bytes());
        assert_eq!(out.error.as_deref(), Some("exit code 1"));
        assert_eq!(out.log.len(), OkDetail::MAX_LOG_LINES);
        assert_eq!(out.log.last().map(String::as_str), Some("second"));
        assert!(out.log.iter().any(|l| l == "[31mred[0m"));
        assert!(out.log.iter().all(|l| !l.chars().any(char::is_control)));
        let long = format!("{{\"stream\":\"{}\"}}", "x".repeat(1000));
        let out = parse_build_stream(long.as_bytes());
        assert_eq!(out.log[0].len(), OkDetail::MAX_LOG_LINE);
        assert_eq!(out.error, None);
    }

    #[test]
    fn built_image_must_carry_the_apps_labels() {
        let app = AppName::parse("blog").unwrap();
        let ok = json!({"Id": DIGEST, "Config": {"Labels": {"keelhost.managed": "true", "keelhost.app": "blog"}}});
        assert_eq!(built_image_id(&ok, &app).unwrap().as_str(), DIGEST);
        let other = json!({"Id": DIGEST, "Config": {"Labels": {"keelhost.managed": "true", "keelhost.app": "shop"}}});
        assert!(built_image_id(&other, &app).is_err());
        let bad_id = json!({"Id": "sha256:zz", "Config": {"Labels": {"keelhost.managed": "true", "keelhost.app": "blog"}}});
        assert!(built_image_id(&bad_id, &app).is_err());
    }

    #[test]
    fn built_images_run_by_id_and_are_verified() {
        let mut r = run();
        assert_eq!(run_image(&r), format!("nginx@{DIGEST}"));
        let id = ImageDigest::parse(DIGEST).unwrap();
        r.image = ImageRef::built(&r.app, &id);
        assert_eq!(run_image(&r), DIGEST);
        assert_eq!(container_config(&r, None)["Image"], DIGEST);
        let mut info = inspected();
        info["Image"] = json!(DIGEST);
        assert!(verify_container(&info, &r, None).is_ok());
        info["Image"] = json!(format!("sha256:{}", "9".repeat(64)));
        assert!(verify_container(&info, &r, None).is_err());
    }

    fn with_volume() -> RunApp {
        let mut r = run();
        r.volume = Some(MountPath::parse("/data").unwrap());
        r
    }

    #[test]
    fn volumes_are_one_private_bind() {
        let r = with_volume();
        let c = container_config(&r, Some(SOURCE));
        let hc = &c["HostConfig"];
        assert_eq!(hc["Binds"], json!([]));
        assert_eq!(
            hc["Mounts"],
            json!([{
                "Type": "bind",
                "Source": SOURCE,
                "Target": "/data",
                "ReadOnly": false,
                "BindOptions": {"Propagation": "rprivate", "NonRecursive": true},
            }])
        );
        assert_eq!(
            container_config(&run(), None)["HostConfig"]["Mounts"],
            json!([])
        );
    }

    #[test]
    fn verify_checks_the_volume_mount() {
        let r = with_volume();
        let c = container_config(&r, Some(SOURCE));
        let mut info = json!({
            "HostConfig": c["HostConfig"].clone(),
            "Config": { "Labels": c["Labels"].clone() },
            "Mounts": [{"Type": "bind", "Source": SOURCE, "Destination": "/data", "RW": true}],
        });
        assert!(verify_container(&info, &r, Some(SOURCE)).is_ok());
        // Docker's own anonymous volumes (image VOLUME lines) are tolerated.
        info["Mounts"]
            .as_array_mut()
            .unwrap()
            .push(json!({"Type": "volume", "Name": "abc", "Destination": "/cache"}));
        assert!(verify_container(&info, &r, Some(SOURCE)).is_ok());

        let mut extra = info.clone();
        extra["Mounts"]
            .as_array_mut()
            .unwrap()
            .push(json!({"Type": "bind", "Source": "/", "Destination": "/host"}));
        assert!(verify_container(&extra, &r, Some(SOURCE)).is_err());

        let mut moved = info.clone();
        moved["HostConfig"]["Mounts"][0]["Source"] = json!("/etc");
        assert!(verify_container(&moved, &r, Some(SOURCE)).is_err());

        let mut unasked = inspected();
        unasked["HostConfig"]["Mounts"] = c["HostConfig"]["Mounts"].clone();
        assert!(verify_container(&unasked, &run(), None).is_err());
        let mut unasked = inspected();
        unasked["Mounts"] = info["Mounts"].clone();
        assert!(verify_container(&unasked, &run(), None).is_err());
    }
}
