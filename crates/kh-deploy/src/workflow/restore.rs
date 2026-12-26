//! Putting an app's files back from a backup (ADR-0021).

use kh_core::AppSlug;
use kh_jobs::Failure;
use kh_protocol::{ContainerState, OkDetail, Operation};

use super::{Deployer, helper_fail, store_fail, unexpected};
use crate::backup::{BackupError, RestoreFailure};
use crate::source::Fetcher;
use crate::{Dns, Helper, Probe};

#[derive(Debug, Clone, Copy)]
pub(super) struct How {
    pub delete_first: bool,
    pub start_after: bool,
}

/// A restore that failed, and whether the app can still use its volume.
struct Failed {
    why: Failure,
    usable: bool,
}

impl How {
    /// Nothing was touched, unless an earlier run of this job was
    /// interrupted after it had deleted the old files.
    fn early(self, why: Failure) -> Failed {
        Failed {
            why,
            usable: !self.delete_first,
        }
    }

    fn failed(self, failure: &RestoreFailure) -> Failed {
        let usable = !(self.delete_first && failure.begun);
        let state = if usable {
            "The old files are still there."
        } else {
            "The old files were deleted first, so the volume is empty and the app stays stopped."
        };
        let error = &failure.error;
        Failed {
            why: Failure::permanent(format!("the files were not restored: {error}. {state}")),
            usable,
        }
    }
}

/// Nothing changed yet, so trying again can only help.
fn retry(e: BackupError) -> Failure {
    if e.is_upstream() || matches!(e, BackupError::Busy(_)) {
        Failure::transient(e.to_string())
    } else {
        Failure::permanent(e.to_string())
    }
}

impl<H: Helper, D: Dns, P: Probe, F: Fetcher> Deployer<H, D, P, F> {
    /// The app is down until its files are in place: what it wrote in
    /// between would be lost.
    pub(super) async fn restore_volume(
        &self,
        slug: &AppSlug,
        snapshot: &str,
        how: How,
    ) -> Result<(), Failure> {
        let (result, usable) = match self.replace_files(slug, snapshot, how).await {
            Ok(()) => (Ok(()), true),
            Err(f) => (Err(f.why), f.usable),
        };
        if !(how.start_after && usable) {
            return result;
        }
        let row = self.store.app(slug.as_str()).map_err(store_fail)?;
        let started = if row.is_some_and(|r| r.stopped) && self.container_exists(slug).await? {
            self.start(slug).await
        } else {
            Ok(())
        };
        // Why the files are not back matters more.
        result.and(started)
    }

    async fn replace_files(&self, slug: &AppSlug, snapshot: &str, how: How) -> Result<(), Failed> {
        let early = |why| how.early(why);
        let t = self.target(slug).map_err(early)?;
        let Some(backups) = &self.backups else {
            return Err(early(Failure::permanent("backups are not available")));
        };
        let restore = backups.begin_restore().map_err(retry).map_err(early)?;
        let found = restore.check(&t.name, snapshot).await;
        found.map_err(retry).map_err(early)?;
        // On a new server the volume does not exist yet.
        if self.ensure_volume(&t).await.map_err(early)?.is_none() {
            return Err(early(Failure::permanent("the app has no volume")));
        }
        if self.container_exists(slug).await.map_err(early)? {
            self.stop(slug).await.map_err(early)?;
        }
        let done = restore
            .run(&t.name, snapshot, how.delete_first)
            .await
            .map_err(|f| how.failed(&f))?;
        tracing::info!(app = slug.as_str(), files = done.files, "volume restored");
        let detail = format!("{} files from {}", done.files, &snapshot[..8]);
        let _ = self
            .store
            .audit("system", "volume.restored", slug.as_str(), &detail);
        Ok(())
    }

    /// Whether the live version has a container. After a restore on a new
    /// server the panel knows the app, but nothing was deployed there.
    async fn container_exists(&self, slug: &AppSlug) -> Result<bool, Failure> {
        let live = self
            .store
            .live_deployment(slug.as_str())
            .map_err(store_fail)?;
        if live.is_none() {
            return Ok(false);
        }
        let (target, _) = self.live_container(slug)?;
        let status = Operation::DockerAppStatus(target);
        match self.helper.call(status).await.map_err(helper_fail)? {
            OkDetail::AppStatus { state, .. } => Ok(state != ContainerState::Missing),
            other => Err(unexpected("docker.app_status", &other)),
        }
    }
}
