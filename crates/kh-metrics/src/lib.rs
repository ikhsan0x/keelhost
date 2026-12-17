//! Metric collectors (host, containers) and rollups into `metrics.db`, one wide row per sample.
//!
//! Phase 0 skeleton: the public surface is intentionally small until the
//! MVP work for this crate starts.

use thiserror::Error;

#[derive(Debug, Error)]
pub enum MetricsError {
    #[error("not implemented yet: {0}")]
    NotImplemented(&'static str),
}
