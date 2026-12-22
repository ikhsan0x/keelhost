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

/// One volume as the helper last reported it (ADR-0012).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VolumeUsage {
    pub app: String,
    /// The volume of the app's database, not the app's own.
    #[serde(default)]
    pub database: bool,
    pub size_bytes: u64,
    pub mounted: bool,
    /// Bytes in use, when the volume is mounted.
    pub used_bytes: Option<u64>,
}

impl VolumeUsage {
    /// Percent of the volume in use, when known.
    pub fn used_pct(&self) -> Option<f64> {
        let used = self.used_bytes?;
        (self.size_bytes > 0).then(|| used as f64 * 100.0 / self.size_bytes as f64)
    }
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
