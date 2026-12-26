//! Which containers use an app's volume, and pausing them for the moment
//! it takes to copy a small one (ADR-0021). A paused process stops between
//! two instructions, so what it wrote so far is what a crash would leave:
//! databases such as SQLite are made to recover from that.

use std::time::Duration;

use kh_protocol::AppName;
use serde_json::Value;

use crate::docker::{DockerApi, DockerError, MANAGED_LIST_PATH, parse_managed_list};
use crate::invariants::{container_name, task_name};
use crate::task::parse_task_list;

const THAW_TRIES: u32 = 10;
const THAW_PAUSE: Duration = Duration::from_millis(300);

/// Names of the app and task containers in one of `states`, of one app or
/// of all. Database containers have a volume of their own.
fn in_state(list: &Value, app: Option<&AppName>, states: &[&str]) -> Vec<String> {
    let entries: Vec<Value> = list
        .as_array()
        .into_iter()
        .flatten()
        .filter(|c| {
            let state = c.get("State").and_then(Value::as_str);
            state.is_some_and(|s| states.contains(&s))
        })
        .cloned()
        .collect();
    let entries = Value::Array(entries);
    let mut names: Vec<String> = parse_managed_list(&entries)
        .into_iter()
        .filter(|m| app.is_none_or(|a| *a == m.app))
        .map(|m| container_name(&m.app, m.deployment))
        .collect();
    let tasks = parse_task_list(&entries);
    names.extend(tasks.into_iter().filter(|name| {
        app.is_none_or(|a| {
            let prefix = task_name(a, 0);
            // `kh-task-<app>-s0` without the number.
            name.strip_prefix(&prefix[..prefix.len() - 1])
                .is_some_and(|n| n.bytes().all(|b| b.is_ascii_digit()))
        })
    }));
    names
}

/// Paused containers, which go on when this is dropped.
#[derive(Debug)]
pub struct Paused<'a> {
    docker: &'a DockerApi,
    names: Vec<String>,
}

impl Paused<'_> {
    /// Lets them go on and says whether that worked.
    pub fn resume(mut self) -> Result<(), DockerError> {
        self.resume_all()
    }

    fn resume_all(&mut self) -> Result<(), DockerError> {
        let mut result = Ok(());
        for name in std::mem::take(&mut self.names) {
            if let Err(e) = self.docker.resume(&name) {
                eprintln!("keelhost-helper: resuming {name}: {e}");
                result = Err(e);
            }
        }
        result
    }
}

impl Drop for Paused<'_> {
    fn drop(&mut self) {
        let _ = self.resume_all();
    }
}

impl DockerApi {
    /// Containers that could write to the app's volume right now.
    pub fn volume_users(&self, app: &AppName) -> Result<Vec<String>, DockerError> {
        let list = self.call("GET", MANAGED_LIST_PATH, None)?;
        Ok(in_state(
            &list,
            Some(app),
            &["running", "paused", "restarting"],
        ))
    }

    /// Pauses all of `names`, or none.
    pub fn pause(&self, names: Vec<String>) -> Result<Paused<'_>, DockerError> {
        let mut paused = Paused {
            docker: self,
            names: Vec::new(),
        };
        for name in names {
            // Remembered first: a timeout may still have paused it.
            paused.names.push(name.clone());
            self.change(&format!("/containers/{name}/pause"), self.timeout())?;
        }
        Ok(paused)
    }

    fn resume(&self, name: &str) -> Result<(), DockerError> {
        let mut tries = 0;
        loop {
            let error = match self.change(&format!("/containers/{name}/unpause"), self.timeout()) {
                Ok(_) => return Ok(()),
                Err(e) => e,
            };
            // Refused because it is not paused, or gone: nothing to do.
            let info = self.get_optional(&format!("/containers/{name}/json"));
            if matches!(&info, Ok(info) if !is_paused(info.as_ref())) {
                return Ok(());
            }
            tries += 1;
            if tries == THAW_TRIES {
                return Err(error);
            }
            std::thread::sleep(THAW_PAUSE);
        }
    }

    /// Resumes containers that a helper which crashed left paused. Nothing
    /// else pauses Keelhost's containers. Called at startup.
    pub fn resume_leftovers(&self) -> Result<usize, DockerError> {
        let list = self.call("GET", MANAGED_LIST_PATH, None)?;
        let names = in_state(&list, None, &["paused"]);
        let found = names.len();
        Paused {
            docker: self,
            names,
        }
        .resume()?;
        Ok(found)
    }
}

fn is_paused(info: Option<&Value>) -> bool {
    info.and_then(|i| i.pointer("/State/Paused"))
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_this_apps_running_containers_count() {
        let entry = |name: &str, app: &str, label: &str, state: &str| {
            json!({"Names": [format!("/{name}")], "State": state, "Labels": {
                "keelhost.managed": "true", "keelhost.app": app, label: "3"}})
        };
        let (deployment, schedule) = ("keelhost.deployment", "keelhost.schedule");
        let list = json!([
            entry("kh-app-blog-d3", "blog", deployment, "running"),
            entry("kh-task-blog-s3", "blog", schedule, "paused"),
            entry("kh-task-blog-s3-s3", "blog-s3", schedule, "running"),
            entry("kh-app-shop-d3", "shop", deployment, "paused"),
            entry("kh-app-wiki-d3", "wiki", deployment, "exited"),
            entry("kh-db-blog", "blog", "keelhost.database", "running"),
            json!({"Names": ["/portainer"], "State": "paused", "Labels": {}}),
        ]);
        let users = |name: &str| {
            let app = AppName::parse(name).unwrap();
            in_state(&list, Some(&app), &["running", "paused"])
        };
        assert_eq!(users("blog"), ["kh-app-blog-d3", "kh-task-blog-s3"]);
        assert_eq!(users("blog-s3"), ["kh-task-blog-s3-s3"]);
        assert!(users("wiki").is_empty());
        assert_eq!(
            in_state(&list, None, &["paused"]),
            ["kh-app-shop-d3", "kh-task-blog-s3"]
        );
    }
}
