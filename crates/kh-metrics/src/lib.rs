//! Host and container metrics, and the basic alert rules evaluated on them.
//!
//! Collectors produce one sample per tick; `kh-store` keeps them in
//! `metrics.db`, one wide row per timestamp. Nothing here talks to Docker
//! or the network: container counters come in as [`ContainerReading`]s
//! from whoever asked the helper, and probe results as booleans.

pub mod alerts;
pub mod container;
pub mod host;

pub use alerts::{AlertKind, Evaluator, Signal, Thresholds};
pub use container::{ContainerRates, ContainerReading, ContainerSample};
pub use host::{HostCollector, HostSample};

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// One uptime probe of an app's live deployment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProbeResult {
    pub app: String,
    pub ok: bool,
    /// HTTP status, when the app answered.
    pub status: Option<u16>,
    pub latency_ms: u32,
    /// Why the probe failed, in a few words (never response content).
    pub error: Option<String>,
}

#[derive(Debug, Error)]
pub enum MetricsError {
    #[error("cannot read {path}: {source}")]
    Read {
        path: String,
        source: std::io::Error,
    },
    #[error("unexpected content in {0}")]
    Parse(&'static str),
}
