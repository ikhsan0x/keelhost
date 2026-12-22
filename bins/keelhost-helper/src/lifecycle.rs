//! Stopping, starting and reading the logs of a container that `run_app`
//! made (ADR-0016). The container is found by the name the helper derives,
//! and nothing happens unless its labels say it is Keelhost's.

use std::path::{Path, PathBuf};
use std::time::Duration;

use kh_protocol::{AppName, LogLine};
use serde_json::Value;

use crate::docker::{DockerApi, DockerError, check_managed, error_message};
use crate::http1;
use crate::invariants::container_name;
use crate::logs::{self, Redactor};

/// How long an app has to exit on SIGTERM before Docker kills it.
pub const STOP_GRACE: Duration = Duration::from_secs(10);

/// Cap on the log stream: the most entries a request may ask for, at the
/// 16 KiB Docker allows per entry, plus headers and timestamps.
pub const MAX_LOG_STREAM_BYTES: u64 = 10 * 1024 * 1024;

impl DockerApi {
    fn managed(&self, app: &AppName, deployment: u64) -> Result<(String, Value), DockerError> {
        let name = container_name(app, deployment);
        let info = self
            .get_optional(&format!("/containers/{name}/json"))?
            .ok_or_else(|| {
                DockerError::Conflict(format!("container {name} no longer exists; deploy again"))
            })?;
        check_managed(info.get("Config").unwrap_or(&Value::Null), app, &name)?;
        Ok((name, info))
    }

    /// Sends `POST` to a container. Returns false when Docker answers 304:
    /// the container already is in that state.
    pub(crate) fn change(&self, path: &str, timeout: Duration) -> Result<bool, DockerError> {
        let resp = self.raw("POST", path, None, timeout, http1::MAX_RESPONSE_BYTES)?;
        match resp.status {
            304 => Ok(false),
            _ if resp.is_success() => Ok(true),
            status => Err(DockerError::Status {
                status,
                message: error_message(&resp.body),
            }),
        }
    }

    /// Stops the container and keeps it. `unless-stopped` leaves it down
    /// after a reboot too. Returns whether it was running.
    pub fn stop_app(&self, app: &AppName, deployment: u64) -> Result<bool, DockerError> {
        let (name, _) = self.managed(app, deployment)?;
        let grace = STOP_GRACE.as_secs();
        self.change(
            &format!("/containers/{name}/stop?t={grace}"),
            self.timeout() + STOP_GRACE,
        )
    }

    /// Starts a stopped container again as it was created. `volume` gives
    /// the app's own mounted volume; it is asked for only if the container
    /// has a bind mount, which must be exactly that directory.
    /// Returns whether it was already running.
    pub fn start_app<E: From<DockerError>>(
        &self,
        app: &AppName,
        deployment: u64,
        volume: impl FnOnce() -> Result<PathBuf, E>,
    ) -> Result<bool, E> {
        let (name, info) = self.managed(app, deployment)?;
        let binds = bind_sources(&info);
        if !binds.is_empty() {
            let own = volume()?;
            if binds.iter().any(|b| Path::new(b) != own) {
                return Err(DockerError::VerifyFailed(
                    "the container mounts something other than the app's volume".into(),
                )
                .into());
            }
        }
        let started = self.change(&format!("/containers/{name}/start"), self.timeout())?;
        Ok(!started)
    }

    /// The last `lines` log entries, cleaned and redacted.
    pub fn app_logs(
        &self,
        app: &AppName,
        deployment: u64,
        lines: u16,
    ) -> Result<(Vec<LogLine>, bool), DockerError> {
        let (name, info) = self.managed(app, deployment)?;
        self.container_logs(&name, &info, lines)
    }

    /// `info` is the container's inspect answer, for its environment.
    pub(crate) fn container_logs(
        &self,
        name: &str,
        info: &Value,
        lines: u16,
    ) -> Result<(Vec<LogLine>, bool), DockerError> {
        let resp = self.raw(
            "GET",
            &format!("/containers/{name}/logs?stdout=1&stderr=1&timestamps=1&tail={lines}"),
            None,
            self.timeout(),
            MAX_LOG_STREAM_BYTES,
        )?;
        if !resp.is_success() {
            return Err(DockerError::Status {
                status: resp.status,
                message: error_message(&resp.body),
            });
        }
        let raw = logs::parse_log_stream(&resp.body);
        Ok(logs::answer(&raw, &Redactor::from_inspect(info)))
    }
}

/// Host directories the container binds, from both places Docker keeps
/// them. A bind without a readable source counts as an unknown one.
pub fn bind_sources(info: &Value) -> Vec<String> {
    let host = info.get("HostConfig");
    let list = |key: &str| {
        host.and_then(|h| h.get(key))
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
    };
    let text = |v: Option<&Value>| v.and_then(Value::as_str).unwrap_or_default().to_owned();
    list("Mounts")
        .filter(|m| m.get("Type").and_then(Value::as_str) == Some("bind"))
        .map(|m| text(m.get("Source")))
        .chain(list("Binds").map(|b| text(Some(b))))
        .collect()
}
