//! Keelhost domain types.
//!
//! This crate is deliberately pure: no I/O, no Tokio, no network access.
//! `cargo xtask lint-arch` enforces that rule.

mod app;
pub mod backup;
pub mod cron;
mod error;
mod job;
pub mod net;
mod plan;
pub mod source;

pub use app::{App, AppSlug, Deployment, DeploymentId, DeploymentState, Source, Template};
pub use error::CoreError;
pub use job::{Job, JobId, JobKind, JobState};
pub use plan::{Plan, PlanStep, ResourceRef, RiskLevel};
