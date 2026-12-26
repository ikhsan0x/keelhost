//! Deploys new commits by themselves (ADR-0018). The panel listens on
//! loopback only, so no Git host can send it a webhook; it asks instead,
//! for one branch at a time, with the same guarded `git` and the same
//! repository token as a deploy.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use kh_core::source::GitUrl;
use kh_core::{AppSlug, JobKind, Source};
use kh_jobs::Clock;
use kh_secrets::MasterKey;
use kh_store::{Store, StoreError};
use tokio::sync::Notify;

use crate::source::Fetcher;
use crate::source::access::{self, AccessError};

const CHECK_EVERY: Duration = Duration::from_secs(5 * 60);
/// The first check waits until the server has settled after a boot.
const FIRST_CHECK: Duration = Duration::from_secs(30);

/// What a check of one app came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Checked {
    /// Turned off, stopped, busy with another job, or not from Git.
    Skipped,
    Unchanged,
    /// The branch could not be read; the reason is stored.
    Failed,
    Queued,
}

pub struct AutoDeploy<F> {
    pub store: Arc<Store>,
    /// Opens the tokens of private repositories.
    pub key: Arc<MasterKey>,
    pub fetcher: F,
    /// Wakes the job worker.
    pub jobs: Arc<Notify>,
    pub clock: Clock,
}

impl<F> std::fmt::Debug for AutoDeploy<F> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AutoDeploy").finish_non_exhaustive()
    }
}

/// The repository and branch of a source that comes from Git.
fn git_source(json: &str) -> Option<(GitUrl, String)> {
    let source: Source = serde_json::from_str(json).ok()?;
    let (url, branch) = source.repository()?;
    Some((url, branch.to_owned()))
}

impl<F: Fetcher> AutoDeploy<F> {
    /// The branch's newest commit, or why it could not be read.
    async fn newest(
        &self,
        slug: &str,
        url: &GitUrl,
        branch: &str,
    ) -> Result<Result<String, String>, StoreError> {
        let access = match access::load(&self.store, &self.key, slug, url) {
            Ok(a) => a,
            Err(AccessError::Store(e)) => return Err(e),
            Err(e) => return Ok(Err(e.to_string())),
        };
        let commit = self.fetcher.latest_commit(url, branch, access.as_ref());
        Ok(commit.await.map_err(|e| e.to_string()))
    }

    /// Asks for the branch's newest commit and queues a deploy if it is one
    /// that has not been dealt with. Every commit gets one deploy: when it
    /// fails, or its owner rolls it back, the next commit is waited for.
    pub async fn check(&self, slug: &str) -> Result<Checked, StoreError> {
        // A stopped app stays down, and a busy one is looked at next time.
        // Neither marks the commit as seen.
        let Some(app) = self.store.app(slug)?.filter(|a| !a.stopped) else {
            return Ok(Checked::Skipped);
        };
        let Some((url, branch)) = git_source(&app.source_json) else {
            return Ok(Checked::Skipped);
        };
        if self.store.has_open_job(slug)? {
            return Ok(Checked::Skipped);
        }
        let commit = match self.newest(slug, &url, &branch).await? {
            Ok(c) => c,
            Err(e) => {
                tracing::warn!(app = slug, error = %e, "could not look for new commits");
                let now = (self.clock)();
                self.store.record_auto_check(slug, Err(&e), now)?;
                return Ok(Checked::Failed);
            }
        };
        let now = (self.clock)();
        let state = self.store.auto_deploy(slug)?;
        // It was turned off, or something else began, while Git answered.
        if !state.enabled || self.store.has_open_job(slug)? {
            return Ok(Checked::Skipped);
        }
        let known = state.seen_commit.as_deref() == Some(&commit)
            || self.store.last_deployed_commit(slug)?.as_deref() == Some(&commit);
        if !known {
            self.queue(slug, &commit, now)?;
        }
        self.store.record_auto_check(slug, Ok(&commit), now)?;
        Ok(if known {
            Checked::Unchanged
        } else {
            Checked::Queued
        })
    }

    fn queue(&self, slug: &str, commit: &str, now: i64) -> Result<(), StoreError> {
        let app = AppSlug::parse(slug).map_err(|e| StoreError::NotFound(e.to_string()))?;
        let json = serde_json::to_string(&JobKind::Deploy { app })?;
        self.store.enqueue_job(&json, Some(slug), now)?;
        self.store
            .audit("system", "app.auto_deploy", slug, commit)?;
        self.jobs.notify_one();
        tracing::info!(app = slug, commit, "new commit; deploy queued");
        Ok(())
    }

    async fn check_all(&self) -> Result<(), StoreError> {
        for slug in self.store.auto_deploy_apps()? {
            self.check(&slug).await?;
        }
        Ok(())
    }

    /// Checks until `stop` resolves.
    pub async fn run(self, stop: impl Future<Output = ()>) {
        tokio::pin!(stop);
        let mut wait = FIRST_CHECK;
        loop {
            tokio::select! {
                () = &mut stop => return,
                () = tokio::time::sleep(wait) => {}
            }
            wait = CHECK_EVERY;
            tokio::select! {
                // Dropping a check kills its git.
                () = &mut stop => return,
                r = self.check_all() => if let Err(e) = r {
                    tracing::warn!(error = %e, "looking for new commits failed");
                },
            }
        }
    }
}

#[cfg(test)]
#[path = "auto_deploy/tests.rs"]
mod tests;
