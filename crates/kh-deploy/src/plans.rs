//! Carries out approved plans (ADR-0025), one step after the other. Each
//! step is an ordinary job, the same one a button in the panel queues; the
//! next one waits until it has succeeded, and a failure ends the plan.
//!
//! A plan only runs with an approval that matches it (`kh_policy`). The
//! approval's 15 minutes are for the start: a build can take longer, so
//! later steps are checked against the time the plan started.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use kh_core::{AppSlug, DeploymentId, JobKind, Plan, PlanStep};
use kh_jobs::Clock;
use kh_policy::Approval;
use kh_store::app_edit::AppSettings;
use kh_store::apps::AppLimits;
use kh_store::assistant::{Origin, PlanRow};
use kh_store::jobs::state;
use kh_store::{Store, StoreError};
use tokio::sync::Notify;

/// How often a plan under way is looked at.
const CHECK_EVERY: Duration = Duration::from_secs(2);
/// Without a plan, only an approval or this wakes the runner.
const IDLE: Duration = Duration::from_secs(60);

pub struct PlanRunner {
    pub store: Arc<Store>,
    /// Wakes the job worker.
    pub jobs: Arc<Notify>,
    /// Woken when a plan is approved.
    pub approved: Arc<Notify>,
    pub clock: Clock,
}

impl std::fmt::Debug for PlanRunner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PlanRunner").finish_non_exhaustive()
    }
}

/// Why a plan ends without success.
enum Stop {
    Because(String),
    Store(StoreError),
}

impl From<StoreError> for Stop {
    fn from(e: StoreError) -> Self {
        Stop::Store(e)
    }
}

fn because(e: impl ToString) -> Stop {
    Stop::Because(e.to_string())
}

/// What there is to do now.
#[derive(PartialEq, Eq)]
enum Next {
    /// The step's job is queued or runs.
    Wait,
    /// The step is done.
    Advance,
    /// Every step is done.
    End,
}

impl PlanRunner {
    /// Reads the plan and checks that it is what was approved.
    fn approved_plan(&self, row: &PlanRow) -> Result<Plan, Stop> {
        let plan: Plan = serde_json::from_str(&row.plan_json).map_err(because)?;
        let approval = row.approval_json.as_deref().unwrap_or_default();
        let approval: Approval = serde_json::from_str(approval).map_err(because)?;
        let at = row.started_at.unwrap_or_else(|| (self.clock)());
        let at = u64::try_from(at).map_err(because)?;
        // The user is part of the approval; who may approve was decided
        // when it was granted.
        approval
            .verify(&plan, &approval.user_id, at)
            .map_err(because)?;
        Ok(plan)
    }

    fn turn(&self, row: &PlanRow) -> Result<Next, Stop> {
        if let Some(job) = row.job_id {
            // Also with the AI off: the job runs anyway, and its end counts.
            let job = self
                .store
                .job(job)?
                .ok_or_else(|| because("its job is gone"))?;
            return match job.state.as_str() {
                state::SUCCEEDED => Ok(Next::Advance),
                state::FAILED => Err(because(
                    job.last_error.unwrap_or_else(|| "the job failed".into()),
                )),
                _ => Ok(Next::Wait),
            };
        }
        let plan = self.approved_plan(row)?;
        let Some(step) = plan.steps.get(row.step as usize) else {
            return Ok(Next::End);
        };
        if row.origin == Origin::Ai.as_str() && !self.store.ai_enabled()? {
            return Err(because("the AI was turned off"));
        }
        match step {
            PlanStep::RestartApp { app } => {
                self.queue(row, app, JobKind::Restart { app: app.clone() })
            }
            PlanStep::Redeploy { app } => {
                self.queue(row, app, JobKind::Deploy { app: app.clone() })
            }
            PlanStep::Rollback { app, to_deployment } => self.queue(
                row,
                app,
                JobKind::Rollback {
                    app: app.clone(),
                    to: DeploymentId(*to_deployment),
                },
            ),
            PlanStep::ApplyRoute { app, domains } => {
                if self.app(app)?.domains != *domains {
                    return Err(because("the app's domains have changed since"));
                }
                self.queue(row, app, JobKind::ApplyRoute { app: app.clone() })
            }
            PlanStep::ScaleMemory { app, limit_mib } => self.set_memory(row, app, *limit_mib),
        }
    }

    fn app(&self, app: &AppSlug) -> Result<kh_store::apps::AppRow, Stop> {
        self.store
            .app(app.as_str())?
            .ok_or_else(|| because("the app no longer exists"))
    }

    fn queue(&self, row: &PlanRow, app: &AppSlug, kind: JobKind) -> Result<Next, Stop> {
        self.app(app)?;
        let json = serde_json::to_string(&kind).map_err(because)?;
        self.store
            .queue_plan_step(row.id, &json, app.as_str(), (self.clock)())?;
        let actor = row.approved_by.as_deref().unwrap_or("system");
        self.store.audit(
            actor,
            "job.enqueue",
            app.as_str(),
            &format!("{json} (plan {})", row.id),
        )?;
        self.jobs.notify_one();
        Ok(Next::Wait)
    }

    /// Saves the limit like the app's settings page does; the redeploy that
    /// has to follow applies it. Safe to repeat after a crash.
    fn set_memory(&self, row: &PlanRow, app: &AppSlug, memory_mib: u32) -> Result<Next, Stop> {
        let found = self.app(app)?;
        let settings = AppSettings {
            source_json: &found.source_json,
            internal_port: found.internal_port,
            limits: AppLimits {
                memory_mib,
                ..found.limits
            },
        };
        self.store
            .update_app(app.as_str(), &settings, (self.clock)())?;
        let actor = row.approved_by.as_deref().unwrap_or("system");
        self.store.audit(
            actor,
            "app.update",
            app.as_str(),
            &format!("memory {memory_mib} MiB (plan {})", row.id),
        )?;
        Ok(Next::Advance)
    }

    fn end(&self, id: i64, error: Option<&str>) -> Result<(), StoreError> {
        self.store.finish_plan(id, error, (self.clock)())?;
        let action = if error.is_some() {
            "plan.failed"
        } else {
            "plan.succeeded"
        };
        self.store
            .audit("system", action, &id.to_string(), error.unwrap_or_default())
    }

    /// Moves every running plan as far as it goes now. Returns whether any
    /// is still under way.
    pub fn tick(&self) -> Result<bool, StoreError> {
        let mut waiting = false;
        for row in self.store.running_plans()? {
            let id = row.id;
            let mut row = Some(row);
            while let Some(now) = row.take().filter(|r| r.state == "running") {
                match self.turn(&now) {
                    Ok(Next::Wait) => waiting = true,
                    Ok(Next::Advance) => {
                        self.store.next_plan_step(id, (self.clock)())?;
                        row = self.store.plan(id)?;
                    }
                    Ok(Next::End) => self.end(id, None)?,
                    Err(Stop::Because(why)) => {
                        tracing::warn!(plan = id, error = %why, "plan stopped");
                        self.end(id, Some(&why))?;
                    }
                    Err(Stop::Store(e)) => return Err(e),
                }
            }
        }
        Ok(waiting)
    }

    /// Runs until `stop` resolves. Plans go on after a restart.
    pub async fn run(self, stop: impl Future<Output = ()>) {
        tokio::pin!(stop);
        loop {
            let under_way = self.tick().unwrap_or_else(|e| {
                tracing::warn!(error = %e, "could not look at plans");
                true
            });
            let wait = if under_way { CHECK_EVERY } else { IDLE };
            tokio::select! {
                () = &mut stop => return,
                () = self.approved.notified() => {}
                () = tokio::time::sleep(wait) => {}
            }
        }
    }
}

#[cfg(test)]
mod tests;
