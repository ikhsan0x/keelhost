//! Durable job engine.
//!
//! Jobs live in the state store (`kh-store::jobs`), so a restart loses
//! nothing: jobs that were running when the panel stopped are queued again
//! on startup, and each workflow is written to be safe to run twice. Jobs
//! for one app never run at the same time. Jobs for different apps run one
//! after the other, but none waits for a long one ([`Runner::is_long`]).
//!
//! The engine knows nothing about deploys. A [`Runner`] (see `kh-deploy`)
//! does the work; the engine only claims, retries and records.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use kh_core::JobState;
use kh_store::Store;
use kh_store::jobs::JobRow;
use thiserror::Error;
use tokio::sync::Notify;
use tokio::task::JoinSet;

/// A job that keeps failing stops after this many attempts.
pub const MAX_ATTEMPTS: i64 = 3;

/// Retry delay after the given attempt: 10 s, 40 s, 160 s ...
pub fn backoff_secs(attempt: i64) -> i64 {
    10 * 4_i64.saturating_pow(u32::try_from(attempt.clamp(1, 6) - 1).unwrap_or(0))
}

/// How often an idle worker looks for jobs that became runnable by time
/// (`run_after`) rather than by a [`Notify`].
const IDLE_POLL: Duration = Duration::from_secs(5);

#[derive(Debug, Error)]
pub enum JobError {
    #[error(transparent)]
    Core(#[from] kh_core::CoreError),
    #[error(transparent)]
    Store(#[from] kh_store::StoreError),
}

/// Why a job did not succeed. `retryable` failures are tried again with
/// backoff; others fail the job at once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub message: String,
    pub retryable: bool,
}

impl Failure {
    pub fn permanent(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            retryable: false,
        }
    }

    pub fn transient(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            retryable: true,
        }
    }
}

pub trait Runner: Send + Sync + 'static {
    fn run(&self, job: &JobRow) -> impl Future<Output = Result<(), Failure>> + Send;

    /// A long job, which may take hours, runs next to the others. When the
    /// panel stops it is dropped where it is, and runs again from the start
    /// when the panel is back.
    fn is_long(&self, _job: &JobRow) -> bool {
        false
    }
}

pub type Clock = Arc<dyn Fn() -> i64 + Send + Sync>;

pub struct Worker<R> {
    store: Arc<Store>,
    runner: Arc<R>,
    notify: Arc<Notify>,
    clock: Clock,
}

impl<R> std::fmt::Debug for Worker<R> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Worker").finish_non_exhaustive()
    }
}

fn state_name(s: JobState) -> &'static str {
    match s {
        JobState::Succeeded => kh_store::jobs::state::SUCCEEDED,
        _ => kh_store::jobs::state::FAILED,
    }
}

impl<R: Runner> Worker<R> {
    pub fn new(store: Arc<Store>, runner: Arc<R>, notify: Arc<Notify>, clock: Clock) -> Self {
        Self {
            store,
            runner,
            notify,
            clock,
        }
    }

    /// Claims and runs one job. Returns false when nothing was runnable.
    pub async fn run_once(&self) -> Result<bool, JobError> {
        let Some(job) = self.store.claim_job((self.clock)())? else {
            return Ok(false);
        };
        self.work(job).await?;
        Ok(true)
    }

    async fn work(&self, job: JobRow) -> Result<(), JobError> {
        tracing::info!(job = job.id, app = ?job.app_slug, attempt = job.attempts, "job started");
        let outcome = self.runner.run(&job).await;
        let now = (self.clock)();
        match outcome {
            Ok(()) => {
                self.store
                    .finish_job(job.id, state_name(JobState::Succeeded), None, now)?;
                tracing::info!(job = job.id, "job succeeded");
            }
            Err(f) if f.retryable && job.attempts < MAX_ATTEMPTS => {
                let at = now + backoff_secs(job.attempts);
                self.store.retry_job(job.id, at, &f.message, now)?;
                tracing::warn!(job = job.id, error = %f.message, retry_at = at, "job will be retried");
            }
            Err(f) => {
                self.store.finish_job(
                    job.id,
                    state_name(JobState::Failed),
                    Some(&f.message),
                    now,
                )?;
                tracing::warn!(job = job.id, error = %f.message, "job failed");
            }
        }
        Ok(())
    }

    /// Runs jobs until `shutdown` resolves. A running job is finished
    /// before the worker stops, unless it is a long one.
    pub async fn run(self, shutdown: impl Future<Output = ()>) -> Result<(), JobError> {
        let requeued = self.store.requeue_running_jobs((self.clock)())?;
        if requeued > 0 {
            tracing::warn!(requeued, "jobs interrupted by a restart were queued again");
        }
        let this = Arc::new(self);
        // Dropping the set at the end stops what is left in it.
        let mut long = JoinSet::new();
        tokio::pin!(shutdown);
        loop {
            while let Some(job) = this.store.claim_job((this.clock)())? {
                if this.runner.is_long(&job) {
                    let this = this.clone();
                    long.spawn(async move { this.work(job).await });
                } else {
                    this.work(job).await?;
                }
            }
            tokio::select! {
                () = &mut shutdown => return Ok(()),
                () = this.notify.notified() => {}
                () = tokio::time::sleep(IDLE_POLL) => {}
                // Another job for the same app may have waited for it.
                Some(done) = long.join_next() => match done {
                    Ok(result) => result?,
                    Err(e) => tracing::error!(error = %e, "a long job broke down"),
                },
            }
        }
    }
}

#[cfg(test)]
mod tests;
