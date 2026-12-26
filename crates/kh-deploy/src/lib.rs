//! Deploy workflow. This crate turns stored apps into typed helper
//! requests (`kh-protocol`); it never talks to Docker or Caddy itself.
//!
//! A deploy is blue-green: the new container starts next to the old one on
//! its own loopback port, must answer a health probe, and only then does
//! the route move to it. The old container is removed after the switch. If
//! anything fails before the switch, the new container is removed and the
//! old one keeps serving.

pub mod auto_deploy;
pub mod backup;
mod database;
mod dns;
mod files;
mod firewall;
mod helper;
pub mod images;
mod logs;
pub mod monitor;
pub mod notify;
pub mod plans;
mod probe;
pub mod source;
pub mod tasks;
pub mod template;
pub mod volumes;
mod workflow;

pub use auto_deploy::AutoDeploy;
pub use database::{DumpAll, Dumper, db_scope};
pub use dns::{CLOUDFLARE_NAME, CLOUDFLARE_SCOPE, CloudflareDns, Dns, DnsError, NoDns};
pub use files::{FileAccess, FileOp, FileResult};
pub use firewall::{FirewallAccess, FirewallOp, SshGuardOp};
pub use helper::{Helper, HelperClient, HelperError};
pub use images::{ImageCount, ImageUsage, Images};
pub use logs::{LogReader, LogTail};
pub use monitor::{Monitor, MonitorConfig, Notifier, WEBHOOK_NAME, WEBHOOK_SCOPE, WebhookNotifier};
pub use plans::PlanRunner;
pub use probe::{HttpProbe, Probe, check_once};
pub use tasks::{TaskError, TaskStarter, Tasks};
pub use template::WORDPRESS_SETUP;
pub use workflow::{Deployer, DeployerConfig, env_scope, settings, settle_public_api};

use kh_core::AppSlug;
use kh_protocol::{AppName, Hostname};
use thiserror::Error;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum DeployError {
    #[error("app has no domains to route")]
    NoDomains,
    #[error("invalid value for the helper protocol: {0}")]
    InvalidForProtocol(String),
}

/// The helper's name for an app. Slugs are a subset of helper app names,
/// so this only fails for reserved names.
pub fn app_name(slug: &AppSlug) -> Result<AppName, DeployError> {
    AppName::parse(slug.as_str()).map_err(DeployError::InvalidForProtocol)
}

pub fn hostnames(domains: &[String]) -> Result<Vec<Hostname>, DeployError> {
    if domains.is_empty() {
        return Err(DeployError::NoDomains);
    }
    domains
        .iter()
        .map(|d| Hostname::parse(d).map_err(DeployError::InvalidForProtocol))
        .collect()
}
