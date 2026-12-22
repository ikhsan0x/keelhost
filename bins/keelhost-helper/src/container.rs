//! What every container the helper makes has in common: the P0 isolation
//! defaults and the check that Docker applied them. App containers
//! (`docker`) add a loopback port, task containers (`task`) a command.

use kh_protocol::{AppName, EnvVar, ImageRef, Limits, MountPath};
use serde_json::{Map, Value, json};

use crate::docker::{APP_LABEL, DockerError};
use crate::invariants::{MANAGED_LABEL, network_name};

/// The parts of a request that shape its container.
#[derive(Debug, Clone, Copy)]
pub struct Spec<'a> {
    pub app: &'a AppName,
    pub image: &'a ImageRef,
    pub limits: Limits,
    pub env: &'a [EnvVar],
    /// The one bind mount a container may have: the app's volume, as the
    /// host directory the helper found and the path in the container.
    pub volume: Option<(&'a str, &'a MountPath)>,
}

/// What `Image` says in the create body. A local build is named by its
/// image id: `repo@digest` only works for images that came from a registry.
pub fn run_image(image: &ImageRef) -> String {
    match image.digest() {
        Some(id) if image.is_built() => id.as_str().to_owned(),
        _ => image.as_str().to_owned(),
    }
}

/// `HostConfig.PortBindings` of an inspected container.
pub fn port_bindings(info: &Value) -> Map<String, Value> {
    info.get("HostConfig")
        .and_then(|h| h.get("PortBindings"))
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default()
}

impl Spec<'_> {
    /// A container on the app's own network with no way in: no ports, no
    /// alias, no restarts. Callers add only what theirs needs.
    pub fn config(&self) -> Value {
        let env: Vec<String> = self
            .env
            .iter()
            .map(|e| format!("{}={}", e.name.as_str(), e.value.expose()))
            .collect();
        let memory = i64::from(self.limits.memory_mib) * 1024 * 1024;
        let nano_cpus = i64::from(self.limits.cpu_millis) * 1_000_000;
        let network = network_name(self.app);
        let mounts: Vec<Value> = self
            .volume
            .map(|(source, target)| {
                json!({
                    "Type": "bind",
                    "Source": source,
                    "Target": target.as_str(),
                    "ReadOnly": false,
                    "BindOptions": { "Propagation": "rprivate", "NonRecursive": true },
                })
            })
            .into_iter()
            .collect();
        json!({
            "Image": run_image(self.image),
            "Env": env,
            "Labels": { MANAGED_LABEL: "true", APP_LABEL: self.app.as_str() },
            "HostConfig": {
                "NetworkMode": &network,
                "PortBindings": {},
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
                "PidsLimit": self.limits.pids,
                "IpcMode": "private",
                "Init": true,
                "LogConfig": { "Type": "local", "Config": { "max-size": "10m", "max-file": "3" } },
                "RestartPolicy": { "Name": "no" },
            },
            "NetworkingConfig": { "EndpointsConfig": { &network: {} } },
        })
    }

    /// Checks everything [`Spec::config`] asked for, except ports: whether
    /// there may be any is up to the caller.
    pub fn verify(&self, info: &Value) -> Result<(), DockerError> {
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
        if hc.get("NetworkMode").and_then(Value::as_str) != Some(network_name(self.app).as_str()) {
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
        if !mounts_match(hc, info, self.volume.map(|(s, t)| (s, t.as_str()))) {
            return fail("container has mounts other than its own volume");
        }
        let memory = hc.get("Memory").and_then(Value::as_i64).unwrap_or(0);
        if memory <= 0 || hc.get("PidsLimit").and_then(Value::as_i64).unwrap_or(0) <= 0 {
            return fail("resource limits are missing");
        }
        if let Some(id) = self.image.digest().filter(|_| self.image.is_built())
            && info.get("Image").and_then(Value::as_str) != Some(id.as_str())
        {
            return fail("container does not run the built image");
        }
        Ok(())
    }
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
