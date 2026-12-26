//! `volume.destroy` and `docker.clean_images`: what frees disk space takes
//! locks of its own.

use std::path::Path;
use std::sync::{MutexGuard, TryLockError};

use kh_protocol::{CleanImages, DestroyVolume, ErrorCode, OkDetail};
use serde_json::Value;

use super::{OpError, Server, docker_err, violation, volume_err};
use crate::docker::{DockerApi, DockerError};
use crate::invariants;
use crate::volume::{VolumeId, paths};

/// Names of the containers in a list that mount something in `dir`. All of
/// them count, also stopped ones and those Keelhost did not make.
fn containers_with(list: &Value, dir: &Path) -> Result<Vec<String>, DockerError> {
    let list = list
        .as_array()
        .ok_or_else(|| DockerError::BadJson("the container list is no list".into()))?;
    let uses = |c: &&Value| {
        let mounts = c.get("Mounts").and_then(Value::as_array);
        mounts.into_iter().flatten().any(|m| {
            let source = m.get("Source").and_then(Value::as_str);
            source.is_some_and(|s| Path::new(s).starts_with(dir))
        })
    };
    Ok(list
        .iter()
        .filter(uses)
        .map(|c| {
            let name = c.pointer("/Names/0").and_then(Value::as_str);
            name.unwrap_or("a container").trim_start_matches('/').into()
        })
        .collect())
}

impl DockerApi {
    fn containers_with(&self, dir: &Path) -> Result<Vec<String>, DockerError> {
        containers_with(&self.call("GET", "/containers/json?all=true", None)?, dir)
    }
}

impl Server {
    /// Deletes a volume that no container has.
    pub(super) fn destroy_volume(&self, args: &DestroyVolume) -> Result<OkDetail, OpError> {
        invariants::check_destroy_volume(args).map_err(violation)?;
        // The order in which an import takes them.
        let _transfers = match self.transfers.try_lock() {
            Ok(guard) => guard,
            Err(TryLockError::Poisoned(e)) => e.into_inner(),
            Err(TryLockError::WouldBlock) => {
                return Err((
                    ErrorCode::Conflict,
                    "a volume is being backed up or restored; try again when that is done".into(),
                ));
            }
        };
        let _ops = lock(&self.ops);
        let _files = lock(&self.files);
        let volumes = self.volumes()?;
        let id = VolumeId::new(&args.app, args.kind);
        let mount = paths(&volumes.config().dir, &id).mount;
        let users = self.docker.containers_with(&mount).map_err(docker_err)?;
        if let Some(user) = users.first() {
            return Err((
                ErrorCode::Conflict,
                format!(
                    "the container {user} still has this volume, so it was not deleted; \
                     deploy the app again, or remove that container"
                ),
            ));
        }
        let existed = volumes.destroy(&id).map_err(volume_err)?;
        Ok(OkDetail::VolumeDestroyed { existed })
    }

    /// Holds the lock of a build, because an image without a name may be a
    /// step of one that is being made. Everything else goes on: Docker
    /// itself refuses to remove an image that a container uses.
    pub(super) fn clean_images(&self, args: &CleanImages) -> Result<OkDetail, OpError> {
        invariants::check_clean_images(args).map_err(violation)?;
        let _builds = (!args.dry_run).then(|| lock(&self.builds));
        let done = self.docker.clean_images(args).map_err(docker_err)?;
        Ok(OkDetail::ImagesCleaned {
            removed: done.removed,
            freed_bytes: done.freed_bytes,
            images: done.left.images,
            total_bytes: done.left.bytes,
        })
    }
}

fn lock<T>(mutex: &std::sync::Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn every_container_with_the_volume_counts() {
        let c = |name: &str, state: &str, source: &str| {
            json!({"Names": [format!("/{name}")], "State": state,
                "Mounts": [{"Type": "volume", "Name": "x", "Source": "/var/lib/docker/x"},
                    {"Type": "bind", "Source": source}]})
        };
        let list = json!([
            c("kh-app-blog-d3", "exited", "/v/mnt/blog/data"),
            c("mine", "running", "/v/mnt/blog"),
            c("kh-app-blog2-d1", "running", "/v/mnt/blog2/data"),
            c("kh-db-blog", "running", "/v/mnt/blog.db/data"),
            json!({"Names": ["/plain"], "Mounts": []}),
        ]);
        let users = |dir: &str| containers_with(&list, Path::new(dir)).unwrap();
        assert_eq!(users("/v/mnt/blog"), ["kh-app-blog-d3", "mine"]);
        assert_eq!(users("/v/mnt/blog.db"), ["kh-db-blog"]);
        assert!(users("/v/mnt/shop").is_empty());
        assert!(containers_with(&json!({}), Path::new("/v")).is_err());
    }
}
