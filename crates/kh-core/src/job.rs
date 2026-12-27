use serde::{Deserialize, Serialize};

use crate::{AppSlug, CoreError};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct JobId(pub u64);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum JobKind {
    Deploy {
        app: AppSlug,
    },
    Rollback {
        app: AppSlug,
        to: crate::DeploymentId,
    },
    Backup {
        app: AppSlug,
    },
    ApplyRoute {
        app: AppSlug,
    },
    /// Stops the live container and keeps it.
    Stop {
        app: AppSlug,
    },
    /// Starts the stopped live container again.
    Start {
        app: AppSlug,
    },
    Restart {
        app: AppSlug,
    },
    /// Creates the app's database, or restarts it with new settings.
    ApplyDatabase {
        app: AppSlug,
    },
    DumpDatabase {
        app: AppSlug,
    },
    /// Removes the database's container and keeps its volume.
    RemoveDatabase {
        app: AppSlug,
    },
    /// Replaces the files in the app's volume with those in a backup.
    RestoreVolume {
        app: AppSlug,
        /// The snapshot's full id.
        snapshot: String,
        /// Delete the current files before the backup is read, for a
        /// volume without room for both.
        delete_first: bool,
        /// The app ran when this was asked for. Kept here, because the job
        /// stops the app and may run a second time.
        start_after: bool,
    },
    /// Creates the app's Redis, or restarts it with new settings.
    ApplyCache {
        app: AppSlug,
    },
    RemoveCache {
        app: AppSlug,
    },
    /// Makes a volume larger while the app keeps running.
    GrowVolume {
        app: AppSlug,
        /// The volume of the app's database, not the app's own.
        database: bool,
        size_mib: u32,
    },
    /// Deletes a volume that neither an app nor a database has any more,
    /// with everything in it. The app may be gone too.
    DestroyVolume {
        app: AppSlug,
        database: bool,
    },
    /// Removes images that no app needs, also not for a rollback.
    CleanImages,
    /// Opens, moves or closes the panel's public address (ADR-0035), as the
    /// settings say.
    ApplyPublicApi,
    /// Removes the app's route and containers, then its records.
    RemoveApp {
        app: AppSlug,
    },
}

impl JobKind {
    /// The app it is about; `None` for the whole server.
    pub fn app(&self) -> Option<&AppSlug> {
        match self {
            JobKind::Deploy { app }
            | JobKind::Rollback { app, .. }
            | JobKind::Backup { app }
            | JobKind::ApplyRoute { app }
            | JobKind::Stop { app }
            | JobKind::Start { app }
            | JobKind::Restart { app }
            | JobKind::ApplyDatabase { app }
            | JobKind::DumpDatabase { app }
            | JobKind::RemoveDatabase { app }
            | JobKind::RestoreVolume { app, .. }
            | JobKind::ApplyCache { app }
            | JobKind::RemoveCache { app }
            | JobKind::GrowVolume { app, .. }
            | JobKind::DestroyVolume { app, .. }
            | JobKind::RemoveApp { app } => Some(app),
            JobKind::CleanImages | JobKind::ApplyPublicApi => None,
        }
    }
}

/// Durable job lifecycle. Transitions are validated so the job engine
/// cannot persist an impossible state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobState {
    Queued,
    Running,
    Succeeded,
    Failed,
    RollingBack,
    RolledBack,
    Cancelled,
}

impl JobState {
    pub fn can_transition_to(self, next: JobState) -> bool {
        use JobState::*;
        matches!(
            (self, next),
            (Queued, Running)
                | (Queued, Cancelled)
                | (Running, Succeeded)
                | (Running, Failed)
                | (Running, RollingBack)
                | (Failed, RollingBack)
                | (RollingBack, RolledBack)
                | (RollingBack, Failed)
        )
    }

    /// A terminal job never runs again. `Failed` is not terminal because
    /// the engine may still roll it back.
    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            JobState::Succeeded | JobState::RolledBack | JobState::Cancelled
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Job {
    pub id: JobId,
    pub kind: JobKind,
    pub state: JobState,
    pub attempts: u32,
}

impl Job {
    pub fn new(id: JobId, kind: JobKind) -> Self {
        Self {
            id,
            kind,
            state: JobState::Queued,
            attempts: 0,
        }
    }

    pub fn transition(&mut self, next: JobState) -> Result<(), CoreError> {
        if !self.state.can_transition_to(next) {
            return Err(CoreError::InvalidTransition {
                from: self.state,
                to: next,
            });
        }
        if next == JobState::Running {
            self.attempts = self.attempts.saturating_add(1);
        }
        self.state = next;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job() -> Job {
        Job::new(
            JobId(1),
            JobKind::Deploy {
                app: AppSlug::parse("blog").unwrap(),
            },
        )
    }

    #[test]
    fn happy_path() {
        let mut j = job();
        j.transition(JobState::Running).unwrap();
        j.transition(JobState::Succeeded).unwrap();
        assert_eq!(j.attempts, 1);
        assert!(j.state.is_terminal());
    }

    #[test]
    fn failed_job_can_roll_back() {
        let mut j = job();
        j.transition(JobState::Running).unwrap();
        j.transition(JobState::Failed).unwrap();
        j.transition(JobState::RollingBack).unwrap();
        j.transition(JobState::RolledBack).unwrap();
    }

    #[test]
    fn rejects_impossible_transition() {
        let mut j = job();
        let err = j.transition(JobState::Succeeded).unwrap_err();
        assert!(matches!(err, CoreError::InvalidTransition { .. }));
        assert_eq!(j.state, JobState::Queued);
    }
}
