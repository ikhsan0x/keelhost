//! An app's Redis (ADR-0027): one container on the app's own network with
//! the hardening of an app container, no volume and no port on the host.
//! What it holds is gone when it stops.

use kh_protocol::{AppName, Limits, RunCache};
use serde_json::{Value, json};

use crate::container::{self, Spec};
use crate::database::{Status, environment, health_check, keep_running};
use crate::docker::{DockerApi, DockerError};
use crate::invariants::cache_name;

/// Marks the container as a Redis.
pub const CACHE_LABEL: &str = "keelhost.cache";

/// The `redis` user of the Alpine image.
const USER: &str = "999:1000";
const CPU_MILLIS: u32 = 1000;
const PIDS: u32 = 64;

/// Redis takes its password from a file, a command line or standard input.
/// Only the last leaves it neither on disk nor in the list of processes.
/// The shell reads it from the environment, where it is hex digits.
const START: &str = "exec redis-server - \"$@\" <<EOF
requirepass $REDISCLI_AUTH
EOF";

/// Also what `redis-cli` in the container logs in with.
const PASSWORD: &str = "REDISCLI_AUTH";

/// The parts it shares with app containers, handed to `f`.
fn with_spec<T>(req: &RunCache, f: impl FnOnce(&Spec<'_>) -> T) -> Result<T, DockerError> {
    let env = environment(&[(PASSWORD, req.password.expose())])?;
    Ok(f(&Spec {
        app: &req.app,
        image: &req.image,
        limits: Limits {
            memory_mib: req.memory_mib,
            cpu_millis: CPU_MILLIS,
            pids: PIDS,
        },
        env: &env,
        volume: None,
    }))
}

pub fn container_config(req: &RunCache) -> Result<Value, DockerError> {
    let mut c = with_spec(req, |spec| spec.config())?;
    c["User"] = json!(USER);
    c["Labels"][CACHE_LABEL] = json!("redis");
    let memory = format!("{}mb", req.memory_mib / 4 * 3);
    c["Cmd"] = json!([
        "sh",
        "-c",
        START,
        "redis",
        "--maxmemory",
        memory,
        // Makes room by dropping what was stored with a time to live, as
        // caches do. Queues, which have none, are never thrown away.
        "--maxmemory-policy",
        "volatile-lru",
        "--save",
        "",
        "--appendonly",
        "no",
        "--dir",
        "/tmp"
    ]);
    c["Healthcheck"] = health_check(&["redis-cli", "ping"]);
    keep_running(&mut c, RunCache::HOST);
    Ok(c)
}

pub fn verify_container(info: &Value, req: &RunCache) -> Result<(), DockerError> {
    with_spec(req, |spec| spec.verify(info))??;
    if !container::port_bindings(info).is_empty() {
        return Err(DockerError::VerifyFailed("a cache publishes a port".into()));
    }
    Ok(())
}

impl DockerApi {
    /// Replaces the app's Redis container.
    pub fn run_cache(&self, req: &RunCache) -> Result<(String, String), DockerError> {
        // Built first: a mistake in it must not cost the running one.
        let config = container_config(req)?;
        self.remove_cache(&req.app)?;
        let name = cache_name(&req.app);
        let id = self.create_and_start(&name, &config, |info| verify_container(info, req))?;
        Ok((name, id))
    }

    /// Removes the app's Redis container. Returns whether there was one.
    pub fn remove_cache(&self, app: &AppName) -> Result<bool, DockerError> {
        match self.server_container(app, cache_name(app))? {
            Some((name, _)) => self.delete_container(&name, true),
            None => Ok(false),
        }
    }

    pub fn cache_status(&self, app: &AppName) -> Result<Status, DockerError> {
        self.server_status(self.server_container(app, cache_name(app))?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kh_protocol::{DbPassword, ImageRef};

    #[test]
    fn a_cache_is_hardened_and_keeps_its_password_to_itself() {
        let secret = "ab".repeat(16);
        let req = RunCache {
            app: AppName::parse("blog").unwrap(),
            image: ImageRef::parse(&format!("redis@sha256:{}", "1".repeat(64))).unwrap(),
            password: DbPassword::parse(&secret).unwrap(),
            memory_mib: 64,
        };
        let c = container_config(&req).unwrap();
        assert_eq!(c["Labels"]["keelhost.cache"], "redis");
        assert_eq!(c["Labels"]["keelhost.deployment"], Value::Null);
        assert_eq!(c["Cmd"][5], "48mb");
        assert!(!c["Cmd"].to_string().contains(&secret));
        assert!(!c["Healthcheck"].to_string().contains(&secret));
        let hc = &c["HostConfig"];
        assert_eq!(hc["PortBindings"], json!({}));
        assert_eq!(hc["CapDrop"], json!(["ALL"]));
        assert_eq!(hc["ReadonlyRootfs"], json!(true));
        assert_eq!(hc["Mounts"], json!([]));
        assert_eq!(
            c["NetworkingConfig"]["EndpointsConfig"]["kh-net-blog"],
            json!({"Aliases": ["redis"]})
        );
        assert!(verify_container(&c, &req).is_ok());
        for (key, value) in [
            ("PortBindings", json!({"6379/tcp": [{"HostPort": "6379"}]})),
            ("ReadonlyRootfs", json!(false)),
            ("NetworkMode", json!("host")),
        ] {
            let mut weak = c.clone();
            weak["HostConfig"][key] = value;
            assert!(verify_container(&weak, &req).is_err(), "{key}");
        }
    }
}
