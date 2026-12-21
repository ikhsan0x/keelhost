use thiserror::Error;

/// Errors produced while constructing or transitioning domain values.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum CoreError {
    #[error("invalid app slug {0:?}: use 1-32 chars of [a-z0-9-], starting with a letter")]
    InvalidSlug(String),
    #[error("invalid job transition from {from:?} to {to:?}")]
    InvalidTransition {
        from: crate::JobState,
        to: crate::JobState,
    },
    #[error("plan must contain at least one step")]
    EmptyPlan,
    #[error("plan has {0} steps; the limit is {max}", max = crate::Plan::MAX_STEPS)]
    PlanTooLarge(usize),
    #[error("{0}")]
    InvalidSource(String),
    #[error("{0}")]
    InvalidBackup(String),
    #[error("{0}")]
    InvalidSchedule(String),
}
