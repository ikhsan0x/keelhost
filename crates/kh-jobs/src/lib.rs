//! Durable job queue with a single SQLite writer task, a validated state
//! machine (see `kh_core::JobState`) and a reconcile loop.
//!
//! Phase 0 skeleton: the public surface is intentionally small until the
//! MVP work for this crate starts.

use kh_core::{Job, JobState};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum JobError {
    #[error(transparent)]
    Core(#[from] kh_core::CoreError),
    #[error("not implemented yet: {0}")]
    NotImplemented(&'static str),
}

/// Restart policy: a job that keeps failing trips the circuit breaker
/// (3 failed restarts per app per hour, per the blueprint).
pub const MAX_ATTEMPTS: u32 = 3;

/// Moves a running job to `Failed` and decides whether it should be retried.
pub fn fail_and_should_retry(job: &mut Job) -> Result<bool, JobError> {
    job.transition(JobState::Failed)?;
    Ok(job.attempts < MAX_ATTEMPTS)
}
