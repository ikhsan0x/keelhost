//! One-shot task containers (ADR-0018): the same hardening as an app
//! container, but no port, no restarts, a time limit, and removed when the
//! command ends.

use std::collections::BTreeSet;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use kh_protocol::{AppName, LogLine, RunTask};
use serde_json::{Value, json};

use crate::container::{self, Spec};
use crate::docker::{APP_LABEL, DockerApi, DockerError, MANAGED_LIST_PATH};
use crate::invariants::{MANAGED_LABEL, check_deployment, task_name};
use crate::lifecycle::STOP_GRACE;

/// Which schedule a task container belongs to. App containers carry
/// `keelhost.deployment` instead, so neither is ever taken for the other.
pub const SCHEDULE_LABEL: &str = "keelhost.schedule";

/// Output lines kept of one run.
pub const OUTPUT_LINES: u16 = 200;

/// Failed looks at a running task before it is given up. The daemon may be
/// restarting, and the task with it or not.
const MAX_MISSES: u32 = 20;

/// How one task ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finished {
    pub exit_code: i32,
    pub timed_out: bool,
    pub oom_killed: bool,
    pub lines: Vec<LogLine>,
    pub truncated: bool,
}

/// The names of the task containers this process is waiting for.
#[derive(Debug, Default)]
pub struct Running(Mutex<BTreeSet<String>>);

/// Holds a task's place until dropped.
#[derive(Debug)]
pub struct Slot<'a> {
    running: &'a Running,
    name: String,
}

impl Running {
    /// Reserves a place for `name`, or says why there is none.
    pub fn claim(&self, name: &str) -> Result<Slot<'_>, DockerError> {
        let mut set = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if set.contains(name) {
            return Err(DockerError::Conflict(
                "the previous run of this schedule has not ended".into(),
            ));
        }
        if set.len() >= RunTask::MAX_RUNNING {
            return Err(DockerError::Conflict(format!(
                "{} tasks are running already",
                set.len()
            )));
        }
        set.insert(name.to_owned());
        Ok(Slot {
            running: self,
            name: name.to_owned(),
        })
    }

    fn contains(&self, name: &str) -> bool {
        let set = self.0.lock().unwrap_or_else(|e| e.into_inner());
        set.contains(name)
    }
}

impl Slot<'_> {
    pub fn name(&self) -> &str {
        &self.name
    }
}

impl Drop for Slot<'_> {
    fn drop(&mut self) {
        let mut set = self.running.0.lock().unwrap_or_else(|e| e.into_inner());
        set.remove(&self.name);
    }
}

fn spec<'a>(req: &'a RunTask, volume_source: Option<&'a str>) -> Spec<'a> {
    Spec {
        app: &req.app,
        image: &req.image,
        limits: req.limits,
        env: &req.env,
        volume: volume_source.zip(req.volume.as_ref()),
    }
}

/// The task's container. The command replaces the image's entrypoint too,
/// so what runs is exactly what the schedule says.
pub fn container_config(req: &RunTask, volume_source: Option<&str>) -> Value {
    let (program, args) = req.command.args().split_at(1);
    let mut config = spec(req, volume_source).config();
    config["Labels"][SCHEDULE_LABEL] = json!(req.schedule.to_string());
    config["Entrypoint"] = json!(program);
    config["Cmd"] = json!(args);
    config["Healthcheck"] = json!({ "Test": ["NONE"] });
    config
}

pub fn verify_container(
    info: &Value,
    req: &RunTask,
    volume_source: Option<&str>,
) -> Result<(), DockerError> {
    spec(req, volume_source).verify(info)?;
    if !container::port_bindings(info).is_empty() {
        return Err(DockerError::VerifyFailed("a task publishes a port".into()));
    }
    let restart = info
        .get("HostConfig")
        .and_then(|h| h.get("RestartPolicy"))
        .and_then(|r| r.get("Name"))
        .and_then(Value::as_str);
    if !matches!(restart, Some("no" | "")) {
        return Err(DockerError::VerifyFailed("a task would restart".into()));
    }
    Ok(())
}

/// Names of task containers in a container list: labelled as Keelhost's,
/// with exactly the name the helper derives from the labels.
pub fn parse_task_list(list: &Value) -> Vec<String> {
    list.as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| {
            let labels = c.get("Labels")?;
            let label = |k: &str| labels.get(k).and_then(Value::as_str);
            if label(MANAGED_LABEL) != Some("true") {
                return None;
            }
            let app = AppName::parse(label(APP_LABEL)?).ok()?;
            let schedule: u64 = label(SCHEDULE_LABEL)?.parse().ok()?;
            check_deployment(schedule).ok()?;
            let name = task_name(&app, schedule);
            c.get("Names")?
                .as_array()?
                .iter()
                .filter_map(Value::as_str)
                .any(|n| n.strip_prefix('/') == Some(&name))
                .then_some(name)
        })
        .collect()
}

/// `(running, exit code, killed for memory)` of an inspected container.
fn state(info: &Value) -> (bool, i32, bool) {
    let state = info.get("State").unwrap_or(&Value::Null);
    let flag = |k: &str| state.get(k).and_then(Value::as_bool).unwrap_or(false);
    let ended = matches!(
        state.get("Status").and_then(Value::as_str),
        Some("exited" | "dead")
    );
    let code = state
        .get("ExitCode")
        .and_then(Value::as_i64)
        .and_then(|c| i32::try_from(c).ok())
        .unwrap_or(-1);
    (!ended, code, flag("OOMKilled"))
}

impl DockerApi {
    /// Removes task containers nobody waits for any more: the helper was
    /// restarted while they ran, or could not remove them.
    pub fn sweep_tasks(&self, running: &Running) -> Result<usize, DockerError> {
        let list = self.call("GET", MANAGED_LIST_PATH, None)?;
        let mut removed = 0;
        for name in parse_task_list(&list) {
            if !running.contains(&name) && self.delete_container(&name, true)? {
                removed += 1;
            }
        }
        Ok(removed)
    }

    /// Creates, checks and starts the task's container.
    pub fn start_task(
        &self,
        slot: &Slot<'_>,
        req: &RunTask,
        volume_source: Option<&str>,
    ) -> Result<(), DockerError> {
        let config = container_config(req, volume_source);
        self.create_and_start(slot.name(), &config, |info| {
            verify_container(info, req, volume_source)
        })
        .map(|_| ())
    }

    /// Waits for a started task, stops it at the time limit, and removes
    /// its container whatever happened.
    pub fn finish_task(&self, slot: &Slot<'_>, timeout: Duration) -> Result<Finished, DockerError> {
        let result = self.follow_task(slot.name(), timeout);
        // A container that stays behind is removed by the next sweep.
        let removed = self.delete_container(slot.name(), true);
        if let (Ok(_), Err(e)) = (&result, removed) {
            eprintln!("keelhost-helper: removing {}: {e}", slot.name());
        }
        result
    }

    fn follow_task(&self, name: &str, timeout: Duration) -> Result<Finished, DockerError> {
        let started = Instant::now();
        let mut misses = 0;
        let mut timed_out = false;
        let info = loop {
            match self.call("GET", &format!("/containers/{name}/json"), None) {
                Ok(info) if !state(&info).0 => break info,
                Ok(_) => misses = 0,
                Err(e) => {
                    misses += 1;
                    if misses > MAX_MISSES || matches!(e, DockerError::Status { status: 404, .. }) {
                        return Err(e);
                    }
                }
            }
            if !timed_out && started.elapsed() >= timeout {
                timed_out = true;
                let grace = STOP_GRACE.as_secs();
                // Docker kills it when the grace period is over.
                self.raw(
                    "POST",
                    &format!("/containers/{name}/stop?t={grace}"),
                    None,
                    self.timeout() + STOP_GRACE,
                    crate::http1::MAX_RESPONSE_BYTES,
                )?;
                continue;
            }
            // Most tasks are short; a long one is not worth many calls.
            let pause = if started.elapsed() < Duration::from_secs(5) {
                Duration::from_millis(200)
            } else {
                Duration::from_secs(1)
            };
            std::thread::sleep(pause);
        };
        let (_, exit_code, oom_killed) = state(&info);
        // One more than is kept, to know whether there was more.
        let (mut lines, mut truncated) = self.container_logs(name, &info, OUTPUT_LINES + 1)?;
        if lines.len() > usize::from(OUTPUT_LINES) {
            lines.remove(0);
            truncated = true;
        }
        Ok(Finished {
            exit_code,
            timed_out,
            oom_killed,
            lines,
            truncated,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kh_protocol::{ImageRef, Limits, MountPath, TaskCommand};

    const SOURCE: &str = "/var/lib/keelhost-volumes/mnt/blog/data";

    fn task() -> RunTask {
        let digest = "1".repeat(64);
        RunTask {
            app: AppName::parse("blog").unwrap(),
            schedule: 3,
            image: ImageRef::parse(&format!("nginx@sha256:{digest}")).unwrap(),
            command: TaskCommand::parse(vec!["php".into(), "a; b".into()]).unwrap(),
            timeout_secs: 60,
            limits: Limits {
                memory_mib: 128,
                cpu_millis: 500,
                pids: 64,
            },
            env: vec![],
            volume: Some(MountPath::parse("/data").unwrap()),
        }
    }

    #[test]
    fn a_task_has_the_hardening_but_no_way_in() {
        let c = container_config(&task(), Some(SOURCE));
        assert_eq!(c["Entrypoint"], json!(["php"]));
        assert_eq!(c["Cmd"], json!(["a; b"]));
        assert_eq!(c["Labels"]["keelhost.schedule"], "3");
        assert_eq!(c["Labels"]["keelhost.deployment"], Value::Null);
        assert_eq!(c["ExposedPorts"], Value::Null);
        let hc = &c["HostConfig"];
        assert_eq!(hc["PortBindings"], json!({}));
        assert_eq!(hc["RestartPolicy"], json!({"Name": "no"}));
        assert_eq!(hc["CapDrop"], json!(["ALL"]));
        assert_eq!(hc["ReadonlyRootfs"], json!(true));
        assert_eq!(hc["Mounts"][0]["Source"], SOURCE);
        // Without an alias nothing on the network mistakes it for the app.
        let net = &c["NetworkingConfig"]["EndpointsConfig"]["kh-net-blog"];
        assert_eq!(net, &json!({}));
        assert!(verify_container(&c, &task(), Some(SOURCE)).is_ok());
    }

    #[test]
    fn verify_rejects_ports_restarts_and_weaker_containers() {
        for (key, value) in [
            ("PortBindings", json!({"80/tcp": [{"HostPort": "80"}]})),
            ("RestartPolicy", json!({"Name": "always"})),
            ("RestartPolicy", json!(null)),
            ("Privileged", json!(true)),
            ("NetworkMode", json!("host")),
            ("Mounts", json!([])),
        ] {
            let mut c = container_config(&task(), Some(SOURCE));
            c["HostConfig"][key] = value.clone();
            let got = verify_container(&c, &task(), Some(SOURCE));
            assert!(got.is_err(), "{key}={value}");
        }
    }

    #[test]
    fn one_run_per_schedule_and_a_few_in_all() {
        let running = Running::default();
        let a = running.claim("a").unwrap();
        assert!(running.claim("a").is_err());
        let b = running.claim("b").unwrap();
        assert!(running.claim("c").is_err());
        drop(a);
        assert!(running.claim("a").is_ok());
        assert_eq!(b.name(), "b");
    }

    #[test]
    fn only_task_containers_are_listed() {
        let entry = |name: &str, app: &str, schedule: &str| {
            json!({"Names": [format!("/{name}")], "Labels": {
                "keelhost.managed": "true", "keelhost.app": app, "keelhost.schedule": schedule}})
        };
        let mut unmanaged = entry("kh-task-blog-s9", "blog", "9");
        unmanaged["Labels"]["keelhost.managed"] = json!("false");
        let list = json!([
            entry("kh-task-blog-s3", "blog", "3"),
            entry("kh-app-blog-d3", "blog", "3"),
            entry("postgres", "blog", "4"),
            entry("kh-task-blog-s0", "blog", "0"),
            unmanaged,
            json!({"Names": ["/kh-app-blog-d1"], "Labels": {
                "keelhost.managed": "true", "keelhost.app": "blog", "keelhost.deployment": "1"}}),
            json!(1),
        ]);
        assert_eq!(parse_task_list(&list), ["kh-task-blog-s3"]);
        assert!(crate::docker::parse_managed_list(&json!([list[0]])).is_empty());
    }

    #[test]
    fn states() {
        let of = |s: Value| state(&json!({ "State": s }));
        assert_eq!(
            of(json!({"Status": "exited", "ExitCode": 3, "OOMKilled": false})),
            (false, 3, false)
        );
        assert_eq!(
            of(json!({"Status": "exited", "ExitCode": 137, "OOMKilled": true})),
            (false, 137, true)
        );
        assert!(of(json!({"Status": "running", "ExitCode": 0})).0);
        // No exit code is no success.
        assert_eq!(of(json!({"Status": "dead"})).1, -1);
    }
}
