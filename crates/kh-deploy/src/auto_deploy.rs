//! Deploys new commits by themselves (ADR-0018). The panel asks the Git host
//! for the newest commit of one branch at a time, with the same guarded
//! `git` and the same repository token as a deploy: every few minutes, and
//! right away when a webhook says that something was pushed (ADR-0035). The
//! webhook only says when to ask. What is deployed is what the host answers.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use kh_core::source::GitUrl;
use kh_core::{AppSlug, JobKind, Source};
use kh_jobs::Clock;
use kh_secrets::MasterKey;
use kh_store::{Store, StoreError};
use tokio::sync::Notify;

use self::pushes::BUSY_WAIT;
use crate::source::Fetcher;
use crate::source::access::{self, AccessError};

mod pushes;

pub use pushes::Pushes;

const CHECK_EVERY: Duration = Duration::from_secs(5 * 60);
/// The first check waits until the server has settled after a boot.
const FIRST_CHECK: Duration = Duration::from_secs(30);

/// What a check of one app came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Checked {
    /// Turned off, stopped, or not from Git.
    Skipped,
    /// Another job for the app waits or runs.
    Busy,
    Unchanged,
    /// The branch could not be read; the reason is stored.
    Failed,
    Queued,
}

/// Why an app is looked at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    /// It was its turn.
    Round,
    /// Its Git host reported a push.
    Push,
}

pub struct AutoDeploy<F> {
    pub store: Arc<Store>,
    /// Opens the tokens of private repositories.
    pub key: Arc<MasterKey>,
    pub fetcher: F,
    /// Wakes the job worker.
    pub jobs: Arc<Notify>,
    /// Apps with a push to look at, reported through the API.
    pub pushes: Arc<Pushes>,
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
    pub async fn check(&self, slug: &str, reason: Reason) -> Result<Checked, StoreError> {
        if !self.store.auto_deploy(slug)?.enabled {
            return Ok(Checked::Skipped);
        }
        // A stopped app stays down, and a busy one is looked at next time.
        // Neither marks the commit as seen.
        let Some(app) = self.store.app(slug)?.filter(|a| !a.stopped) else {
            return Ok(Checked::Skipped);
        };
        let Some((url, branch)) = git_source(&app.source_json) else {
            return Ok(Checked::Skipped);
        };
        if self.store.has_open_job(slug)? {
            return Ok(Checked::Busy);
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
        if !state.enabled {
            return Ok(Checked::Skipped);
        }
        if self.store.has_open_job(slug)? {
            return Ok(Checked::Busy);
        }
        let known = state.seen_commit.as_deref() == Some(&commit)
            || self.store.last_deployed_commit(slug)?.as_deref() == Some(&commit);
        if !known {
            self.queue(slug, &commit, reason, now)?;
        }
        self.store.record_auto_check(slug, Ok(&commit), now)?;
        Ok(if known {
            Checked::Unchanged
        } else {
            Checked::Queued
        })
    }

    fn queue(&self, slug: &str, commit: &str, reason: Reason, now: i64) -> Result<(), StoreError> {
        let app = AppSlug::parse(slug).map_err(|e| StoreError::NotFound(e.to_string()))?;
        let json = serde_json::to_string(&JobKind::Deploy { app })?;
        self.store.enqueue_job(&json, Some(slug), now)?;
        let detail = match reason {
            Reason::Round => commit.to_owned(),
            Reason::Push => format!("{commit} (webhook)"),
        };
        self.store
            .audit("system", "app.auto_deploy", slug, &detail)?;
        self.jobs.notify_one();
        tracing::info!(app = slug, commit, "new commit; deploy queued");
        Ok(())
    }

    async fn check_all(&self) -> Result<(), StoreError> {
        for slug in self.store.auto_deploy_apps()? {
            self.check(&slug, Reason::Round).await?;
        }
        Ok(())
    }

    /// Looks at every app now and then. This also finds the pushes that no
    /// webhook told of.
    async fn rounds(&self) {
        let mut wait = FIRST_CHECK;
        loop {
            tokio::time::sleep(wait).await;
            wait = CHECK_EVERY;
            if let Err(e) = self.check_all().await {
                tracing::warn!(error = %e, "looking for new commits failed");
            }
        }
    }

    /// Looks at an app when a push is reported. While another job of the
    /// app is open, the push is kept: what came during a build is deployed
    /// after it, all of it at once.
    async fn on_push(&self) {
        loop {
            let slug = self.pushes.next().await;
            match self.check(&slug, Reason::Push).await {
                Ok(Checked::Busy) => self.pushes.later(&slug, BUSY_WAIT),
                Ok(_) => {}
                Err(e) => tracing::warn!(app = slug, error = %e, "looking at a push failed"),
            }
        }
    }

    /// Checks until `stop` resolves.
    pub async fn run(self, stop: impl Future<Output = ()>) {
        // Both on one task, so between two awaits one of them never sees
        // the other halfway: a commit is not queued twice.
        let work = async { tokio::join!(self.rounds(), self.on_push()) };
        tokio::select! {
            // Dropping a check kills its git.
            () = stop => {}
            _ = work => {}
        }
    }
}

#[cfg(test)]
#[path = "auto_deploy/tests.rs"]
mod tests;
