//! Scheduled tasks (ADR-0018): a command that runs in a one-shot container
//! from the image of the app's live deployment. The helper starts it, stops
//! it at its time limit and returns its output with secrets removed; this
//! module decides when, and keeps the history.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use kh_core::cron::Cron;
use kh_jobs::Clock;
use kh_metrics::{AlertKind, Signal};
use kh_protocol::{AppName, Limits, MountPath, OkDetail, Operation, RunTask, TaskCommand};
use kh_secrets::MasterKey;
use kh_store::apps::DeploymentRow;
use kh_store::schedules::{RunEnd, RunTrigger, ScheduleRow};
use kh_store::{Store, StoreError};
use tokio::sync::Semaphore;

use crate::workflow::{app_env, recorded_image};
use crate::{Helper, Notifier};

/// How often the scheduler looks for due schedules.
const CHECK_EVERY: Duration = Duration::from_secs(10);

/// A run that is later than this is left out: after a long outage the
/// tasks of the past hours should not all start at once.
const MAX_DELAY_SECS: i64 = 10 * 60;

/// Alerts of schedules are keyed `task:<schedule>`.
const ALERT_PREFIX: &str = "task:";

#[derive(Debug, thiserror::Error)]
pub enum TaskError {
    #[error("there is no such schedule")]
    NotFound,
    #[error("the app has no live deployment to run it in")]
    NothingLive,
    #[error("the previous run has not ended")]
    AlreadyRunning,
    #[error(transparent)]
    Store(#[from] StoreError),
}

/// Starts a run by hand. Object-safe, for the API.
pub trait TaskStarter: Send + Sync + 'static {
    /// Returns the number of the run, which goes on in the background.
    fn start_now(&self, schedule: i64) -> Result<i64, TaskError>;
}

pub struct Tasks<H, N>(Arc<Inner<H, N>>);

struct Inner<H, N> {
    store: Arc<Store>,
    key: Arc<MasterKey>,
    helper: Arc<H>,
    notifier: Arc<N>,
    clock: Clock,
    /// As many as the helper takes; the others wait here.
    slots: Semaphore,
}

impl<H, N> std::fmt::Debug for Tasks<H, N> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Tasks").finish_non_exhaustive()
    }
}

impl<H, N> Clone for Tasks<H, N> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

/// What the helper reported, or why it could not.
struct Ended {
    exit_code: Option<i32>,
    error: Option<String>,
    output_json: Option<String>,
}

impl<H: Helper, N: Notifier> Tasks<H, N> {
    pub fn new(
        store: Arc<Store>,
        key: Arc<MasterKey>,
        helper: Arc<H>,
        notifier: Arc<N>,
        clock: Clock,
    ) -> Self {
        Self(Arc::new(Inner {
            store,
            key,
            helper,
            notifier,
            clock,
            slots: Semaphore::new(RunTask::MAX_RUNNING),
        }))
    }

    /// Call once at startup, before any run.
    pub fn recover(&self) -> Result<(), StoreError> {
        let n = self.0.store.fail_interrupted_runs((self.0.clock)())?;
        if n > 0 {
            tracing::warn!(runs = n, "tasks were interrupted by a restart");
        }
        Ok(())
    }

    /// Records a run and returns its number and the work left to do.
    fn begin(
        &self,
        id: i64,
        trigger: RunTrigger,
    ) -> Result<(i64, impl Future<Output = ()> + Send + use<H, N>), TaskError> {
        let inner = self.0.clone();
        let schedule = inner.store.schedule(id)?.ok_or(TaskError::NotFound)?;
        let live = inner
            .store
            .live_deployment(&schedule.app_slug)?
            .ok_or(TaskError::NothingLive)?;
        let run = inner
            .store
            .start_run(id, trigger, (inner.clock)())?
            .ok_or(TaskError::AlreadyRunning)?;
        Ok((run, async move {
            let ended = inner.execute(&schedule, &live).await;
            if let Err(e) = inner.record(&schedule, run, trigger, &ended).await {
                tracing::error!(run, error = %e, "could not record a task's end");
            }
        }))
    }

    /// Starts what is due. Returns the numbers of the runs.
    pub fn tick(&self) -> Result<Vec<i64>, StoreError> {
        let store = &self.0.store;
        let now = (self.0.clock)();
        let mut started = Vec::new();
        for s in store.due_schedules(now)? {
            let next = Cron::parse(&s.cron).ok().and_then(|c| c.next_after(now));
            if !store.advance_schedule(s.id, s.next_run_at, next)? {
                continue;
            }
            let late = now - s.next_run_at.unwrap_or(now);
            let stopped = store.app(&s.app_slug)?.is_none_or(|a| a.stopped);
            if late > MAX_DELAY_SECS || stopped {
                tracing::info!(schedule = s.id, late, stopped, "run left out");
                continue;
            }
            match self.begin(s.id, RunTrigger::Schedule) {
                Ok((run, work)) => {
                    tokio::spawn(work);
                    started.push(run);
                }
                Err(TaskError::Store(e)) => return Err(e),
                Err(e) => tracing::info!(schedule = s.id, reason = %e, "run left out"),
            }
        }
        Ok(started)
    }

    /// Resolves alerts of schedules that were deleted or turned off.
    async fn settle_alerts(&self) -> Result<(), StoreError> {
        for key in self.0.store.open_alert_keys()? {
            let Some(id) = key.strip_prefix(ALERT_PREFIX) else {
                continue;
            };
            let schedule = match id.parse() {
                Ok(id) => self.0.store.schedule(id)?,
                Err(_) => None,
            };
            if schedule.as_ref().is_some_and(|s| s.enabled) {
                continue;
            }
            let (subject, message) = match schedule {
                Some(s) => (
                    s.app_slug,
                    format!("the schedule {} was turned off", s.name),
                ),
                None => ("host".to_owned(), "the schedule was deleted".to_owned()),
            };
            self.0.signal(key, subject, false, message).await?;
        }
        Ok(())
    }

    /// Runs until `stop` resolves.
    pub async fn run_schedule(self, stop: impl Future<Output = ()>) {
        tokio::pin!(stop);
        loop {
            tokio::select! {
                () = &mut stop => break,
                () = tokio::time::sleep(CHECK_EVERY) => {}
            }
            let checked = match self.tick() {
                Ok(_) => self.settle_alerts().await,
                Err(e) => Err(e),
            };
            if let Err(e) = checked {
                tracing::warn!(error = %e, "checking the schedules failed");
            }
        }
    }
}

impl<H: Helper, N: Notifier> TaskStarter for Tasks<H, N> {
    fn start_now(&self, schedule: i64) -> Result<i64, TaskError> {
        let (run, work) = self.begin(schedule, RunTrigger::Manual)?;
        tokio::spawn(work);
        Ok(run)
    }
}

impl<H: Helper, N: Notifier> Inner<H, N> {
    /// The helper request. Limits, environment and volume are the app's
    /// current ones; the image is the one that serves right now.
    fn request(&self, s: &ScheduleRow, live: &DeploymentRow) -> Result<RunTask, String> {
        let app = self
            .store
            .app(&s.app_slug)
            .map_err(|e| e.to_string())?
            .ok_or("the app no longer exists")?;
        let image = recorded_image(live).map_err(|f| f.message)?;
        Ok(RunTask {
            app: AppName::parse(&s.app_slug)?,
            schedule: u64::try_from(s.id).map_err(|e| e.to_string())?,
            image,
            command: TaskCommand::parse(s.command.clone())?,
            timeout_secs: s.timeout_secs,
            limits: Limits {
                memory_mib: app.limits.memory_mib,
                cpu_millis: app.limits.cpu_millis,
                pids: app.limits.pids,
            },
            env: app_env(&self.store, &self.key, &s.app_slug).map_err(|f| f.message)?,
            volume: app.volume.map(|v| MountPath::parse(&v.path)).transpose()?,
        })
    }

    async fn execute(&self, s: &ScheduleRow, live: &DeploymentRow) -> Ended {
        let failed = |error: String| Ended {
            exit_code: None,
            error: Some(error),
            output_json: None,
        };
        // Never closed; an error would only mean running one too many.
        let _slot = self.slots.acquire().await;
        let request = match self.request(s, live) {
            Ok(r) => r,
            Err(e) => return failed(e),
        };
        let memory = request.limits.memory_mib;
        match self.helper.call(Operation::DockerRunTask(request)).await {
            Ok(OkDetail::TaskFinished {
                exit_code,
                timed_out,
                oom_killed,
                lines,
                truncated,
            }) => {
                let error = if timed_out {
                    Some(format!(
                        "stopped at its time limit of {} seconds",
                        s.timeout_secs
                    ))
                } else if oom_killed && exit_code != 0 {
                    Some(format!(
                        "ran out of memory (the app's limit is {memory} MiB)"
                    ))
                } else if exit_code != 0 {
                    Some(format!("ended with exit code {exit_code}"))
                } else {
                    None
                };
                let output = serde_json::json!({ "lines": lines, "truncated": truncated });
                Ended {
                    exit_code: Some(exit_code),
                    error,
                    output_json: Some(output.to_string()),
                }
            }
            Ok(other) => failed(format!("unexpected helper answer: {other:?}")),
            Err(e) => failed(e.to_string()),
        }
    }

    async fn record(
        &self,
        s: &ScheduleRow,
        run: i64,
        trigger: RunTrigger,
        ended: &Ended,
    ) -> Result<(), StoreError> {
        let end = RunEnd {
            exit_code: ended.exit_code,
            error: ended.error.as_deref(),
            output_json: ended.output_json.as_deref(),
        };
        if !self.store.finish_run(run, &end, (self.clock)())? {
            tracing::info!(run, "the schedule was deleted while its task ran");
            return Ok(());
        }
        let key = format!("{ALERT_PREFIX}{}", s.id);
        match (&ended.error, trigger) {
            (Some(e), RunTrigger::Schedule) => {
                let message = format!("the task {} of {} failed: {e}", s.name, s.app_slug);
                self.signal(key, s.app_slug.clone(), true, message).await
            }
            // Whoever started it by hand is looking at the result.
            (Some(_), RunTrigger::Manual) => Ok(()),
            (None, _) => {
                let message = format!("the task {} of {} succeeded", s.name, s.app_slug);
                self.signal(key, s.app_slug.clone(), false, message).await
            }
        }
    }

    /// Opens or resolves an alert, and tells the webhook if that changed
    /// anything.
    async fn signal(
        &self,
        key: String,
        subject: String,
        firing: bool,
        message: String,
    ) -> Result<(), StoreError> {
        let now = (self.clock)();
        let kind = AlertKind::TaskFailed;
        let changed = if firing {
            self.store
                .open_alert(&key, kind.as_str(), &subject, &message, now)?
        } else {
            self.store.resolve_alert(&key, &message, now)?
        };
        if changed.is_some() {
            let signal = Signal {
                key,
                kind,
                subject,
                firing,
                message,
            };
            self.notifier.notify(&signal, now).await;
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "tasks/tests.rs"]
mod tests;
