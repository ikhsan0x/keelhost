//! What the panel knows about the server at one moment. Plain data, filled
//! by the panel from its own databases; the runbooks only look at this.

use std::net::IpAddr;

use kh_core::AppSlug;

#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    /// Unix seconds.
    pub now: i64,
    /// Look at this app only; the server itself is always looked at.
    pub focus: Option<AppSlug>,
    pub host: Option<HostFacts>,
    pub apps: Vec<AppFacts>,
    /// Open alerts, and the ones opened in the last day.
    pub alerts: Vec<AlertFacts>,
    pub backup: BackupFacts,
    /// The addresses app domains should point to, if the owner set them.
    pub public_ips: Vec<IpAddr>,
    /// The panel sets DNS records itself (a Cloudflare token is stored).
    pub manages_dns: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct HostFacts {
    pub at: i64,
    pub mem_used: u64,
    pub mem_total: u64,
    pub disk_used: u64,
    pub disk_total: u64,
}

impl HostFacts {
    pub fn mem_pct(&self) -> f64 {
        pct(self.mem_used, self.mem_total)
    }

    pub fn disk_pct(&self) -> f64 {
        pct(self.disk_used, self.disk_total)
    }
}

pub(crate) fn pct(used: u64, total: u64) -> f64 {
    if total == 0 {
        return 0.0;
    }
    used as f64 * 100.0 / total as f64
}

#[derive(Debug, Clone)]
pub struct AppFacts {
    pub slug: AppSlug,
    /// The owner stopped it on purpose.
    pub stopped: bool,
    /// A job for this app is queued or running.
    pub busy: bool,
    pub internal_port: u16,
    pub memory_mib: u32,
    pub domains: Vec<DomainFacts>,
    pub container: Option<ContainerFacts>,
    pub probe: Option<ProbeFacts>,
    pub live: Option<DeploymentFacts>,
    /// The newest deployment, live or not.
    pub last: Option<DeploymentFacts>,
    /// The newest version that was live before and can run again.
    pub previous: Option<u64>,
    /// Percent of its volume in use.
    pub volume_pct: Option<f64>,
    pub database_volume_pct: Option<f64>,
    /// The newest log lines, oldest first. Untrusted: whatever the app
    /// printed. Only filled for apps that show a problem.
    pub log: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct DomainFacts {
    pub name: String,
    /// What it resolves to; empty when it does not. Absent when unknown.
    pub addresses: Option<Vec<IpAddr>>,
}

#[derive(Debug, Clone)]
pub struct ContainerFacts {
    /// `running`, `exited`, `restarting`, `missing`, ...
    pub state: String,
    pub restart_count: u32,
    pub oom_killed: bool,
}

#[derive(Debug, Clone)]
pub struct ProbeFacts {
    pub ok: bool,
    pub status: Option<u16>,
    pub error: Option<String>,
}

#[derive(Debug, Clone)]
pub struct DeploymentFacts {
    pub id: u64,
    /// `live`, `failed`, `building`, ...
    pub state: String,
    pub error: Option<String>,
    /// When it went live or failed; when it began if neither yet.
    pub at: i64,
}

#[derive(Debug, Clone)]
pub struct AlertFacts {
    /// As `kh_metrics::AlertKind` spells it, e.g. `app_down`.
    pub kind: String,
    /// The app, `<app>/database`, `host` or `Backups`.
    pub subject: String,
    pub message: String,
    pub opened_at: i64,
    pub open: bool,
}

#[derive(Debug, Clone, Default)]
pub struct BackupFacts {
    /// A bucket is set up.
    pub configured: bool,
    /// Why the newest run failed; absent if it did not.
    pub last_error: Option<String>,
}
