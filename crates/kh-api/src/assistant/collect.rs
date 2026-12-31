//! Gathers what the runbooks look at, and the secrets that must not leave.

use std::collections::{HashMap, HashSet};
use std::net::IpAddr;
use std::time::Duration;

use futures_util::future::join_all;
use kh_ai::Scrubber;
use kh_ai::facts::{
    AlertFacts, AppFacts, BackupFacts, ContainerFacts, DeploymentFacts, DomainFacts, HostFacts,
    ProbeFacts, Snapshot,
};
use kh_core::AppSlug;
use kh_deploy::{CLOUDFLARE_NAME, CLOUDFLARE_SCOPE, settings as keys};
use kh_metrics::{ContainerSample, ProbeResult, VolumeUsage};
use kh_store::apps::{AppRow, DeploymentRow};
use zeroize::Zeroizing;

use crate::apps::{latest_volumes, slug};
use crate::{ApiResult, AppState};

const DAY: i64 = 24 * 3600;
const LOG_LINES: u16 = 100;
/// Apps whose logs are read for one check.
const LOGS_OF: usize = 5;
const LOG_TIMEOUT: Duration = Duration::from_secs(10);
const DNS_TIMEOUT: Duration = Duration::from_secs(3);
/// Names looked up for one check.
const MAX_LOOKUPS: usize = 20;

/// The last samples of every app.
struct Samples {
    containers: HashMap<String, ContainerSample>,
    probes: HashMap<String, ProbeResult>,
    volumes: Vec<VolumeUsage>,
}

fn samples(state: &AppState) -> ApiResult<Samples> {
    let containers = state.metrics.latest_containers()?.unwrap_or_default().1;
    let probes = state.metrics.latest_probes()?.unwrap_or_default().1;
    Ok(Samples {
        containers: containers.into_iter().map(|c| (c.app.clone(), c)).collect(),
        probes: probes.into_iter().map(|p| (p.app.clone(), p)).collect(),
        volumes: latest_volumes(state)?,
    })
}

pub(super) async fn snapshot(state: &AppState, focus: Option<AppSlug>) -> ApiResult<Snapshot> {
    let now = state.now();
    let samples = samples(state)?;
    let mut apps = Vec::new();
    for name in state.store.app_slugs()? {
        if let Some(row) = state.store.app(&name)? {
            apps.push(app(state, row, &samples)?);
        }
    }
    let alerts: Vec<AlertFacts> = state
        .store
        .alerts(false, 200)?
        .into_iter()
        .filter(|a| a.resolved_at.is_none() || a.opened_at > now - DAY)
        .map(|a| AlertFacts {
            open: a.resolved_at.is_none(),
            kind: a.kind,
            subject: a.subject,
            message: a.message,
            opened_at: a.opened_at,
        })
        .collect();
    let mut out = Snapshot {
        now,
        focus,
        host: state.metrics.latest_host()?.map(|h| HostFacts {
            at: h.at,
            mem_used: h.mem_used,
            mem_total: h.mem_total,
            disk_used: h.disk_used,
            disk_total: h.disk_total,
        }),
        apps,
        alerts,
        backup: backup(state)?,
        public_ips: public_ips(state)?,
        manages_dns: state
            .store
            .secret(CLOUDFLARE_SCOPE, CLOUDFLARE_NAME)?
            .is_some(),
    };
    add_logs(state, &mut out).await;
    if !state.config.offline {
        add_addresses(&mut out).await;
    }
    Ok(out)
}

fn deployment(d: &DeploymentRow) -> DeploymentFacts {
    DeploymentFacts {
        id: u64::try_from(d.id).unwrap_or_default(),
        state: d.state.clone(),
        error: d.error.clone(),
        at: d.finished_at.unwrap_or(d.created_at),
    }
}

fn app(state: &AppState, row: AppRow, samples: &Samples) -> ApiResult<AppFacts> {
    let deployments = state.store.deployments(&row.slug, 20)?;
    let live = state.store.live_deployment(&row.slug)?;
    let volume = |database| {
        samples
            .volumes
            .iter()
            .find(|v| v.app == row.slug && v.database == database)
            .and_then(VolumeUsage::used_pct)
    };
    Ok(AppFacts {
        busy: state.store.has_open_job(&row.slug)?,
        container: samples.containers.get(&row.slug).map(|c| ContainerFacts {
            state: c.state.clone(),
            restart_count: c.restart_count,
            oom_killed: c.oom_killed,
        }),
        probe: samples
            .probes
            .get(&row.slug)
            .filter(|_| !row.stopped)
            .map(|p| ProbeFacts {
                ok: p.ok,
                status: p.status,
                error: p.error.clone(),
            }),
        live: live.as_ref().map(deployment),
        last: deployments.first().map(deployment),
        previous: deployments
            .iter()
            .find(|d| d.can_roll_back())
            .and_then(|d| u64::try_from(d.id).ok()),
        volume_pct: volume(false),
        database_volume_pct: volume(true),
        log: Vec::new(),
        slug: slug(&row.slug)?,
        stopped: row.stopped,
        internal_port: row.internal_port,
        memory_mib: row.limits.memory_mib,
        domains: row
            .domains
            .into_iter()
            .map(|name| DomainFacts {
                name,
                addresses: None,
            })
            .collect(),
    })
}

fn backup(state: &AppState) -> ApiResult<BackupFacts> {
    let configured = match &state.backups {
        Some(b) => b.target()?.is_some(),
        None => false,
    };
    Ok(BackupFacts {
        configured,
        last_error: state
            .store
            .last_backup_run()?
            .filter(|r| configured && r.state == "failed")
            .map(|r| r.error.unwrap_or_else(|| "no reason was recorded".into())),
    })
}

fn public_ips(state: &AppState) -> ApiResult<Vec<IpAddr>> {
    let mut out = Vec::new();
    for key in [keys::PUBLIC_IPV4, keys::PUBLIC_IPV6] {
        let stored = state.store.setting(key)?;
        out.extend(stored.and_then(|v| v.parse::<IpAddr>().ok()));
    }
    Ok(out)
}

/// The newest log lines of an app's live container. Values of its
/// environment are already replaced by the helper.
pub(super) async fn log_lines(
    state: &AppState,
    app: &str,
    lines: u16,
) -> Result<Vec<String>, String> {
    let live = state
        .store
        .live_deployment(app)
        .map_err(|_| "the panel's database did not answer".to_owned())?
        .ok_or("the app has no live deployment")?;
    let reader = state.logs.as_ref().ok_or("logs are not available")?;
    let name = AppSlug::parse(app)
        .ok()
        .and_then(|s| kh_deploy::app_name(&s).ok())
        .ok_or("the app has no valid name")?;
    let id = u64::try_from(live.id).map_err(|_| "bad deployment id")?;
    let tail = tokio::time::timeout(LOG_TIMEOUT, reader.tail(name, id, lines));
    let (lines, _) = tail
        .await
        .map_err(|_| "reading the log took too long")?
        .map_err(|e| e.to_string())?;
    Ok(lines.into_iter().map(|l| l.text).collect())
}

/// Reads the logs of apps that show a problem.
async fn add_logs(state: &AppState, s: &mut Snapshot) {
    let alerted: HashSet<String> = s
        .alerts
        .iter()
        .filter(|a| a.open)
        .map(|a| a.subject.clone())
        .collect();
    let troubled = |a: &AppFacts| {
        a.probe.as_ref().is_some_and(|p| !p.ok)
            || a.container.as_ref().is_some_and(|c| c.state != "running")
            || a.last.as_ref().is_some_and(|d| d.state == "failed")
            || alerted.contains(a.slug.as_str())
    };
    let focus = s.focus.clone();
    let wanted = s
        .apps
        .iter_mut()
        .filter(|a| a.live.is_some() && !a.stopped && focus.as_ref().is_none_or(|f| *f == a.slug))
        .filter(|a| troubled(a))
        .take(LOGS_OF);
    for a in wanted {
        match log_lines(state, a.slug.as_str(), LOG_LINES).await {
            Ok(lines) => a.log = lines,
            Err(e) => tracing::info!(app = %a.slug, error = %e, "checking without its log"),
        }
    }
}

/// Looks up where the domains of the apps lead.
async fn add_addresses(s: &mut Snapshot) {
    let focus = s.focus.clone();
    let lookups = s
        .apps
        .iter_mut()
        .filter(|a| a.live.is_some() && focus.as_ref().is_none_or(|f| *f == a.slug))
        .flat_map(|a| a.domains.iter_mut())
        .take(MAX_LOOKUPS)
        .map(|d| async move { d.addresses = lookup(&d.name).await });
    join_all(lookups).await;
}

/// `None` when DNS gave no clear answer: a resolver that is down must not
/// look like a missing domain.
async fn lookup(name: &str) -> Option<Vec<IpAddr>> {
    let found = tokio::time::timeout(DNS_TIMEOUT, tokio::net::lookup_host((name, 443))).await;
    match found.ok()? {
        Ok(addrs) => Some(addrs.map(|a| a.ip()).collect()),
        Err(e) if means_missing(&e.to_string()) => Some(Vec::new()),
        Err(_) => None,
    }
}

/// The C library's words for "this name does not exist" and "it has no
/// address", as opposed to "try again later".
fn means_missing(error: &str) -> bool {
    [
        "Name or service not known",
        "No address associated with hostname",
        "Name does not resolve",
    ]
    .iter()
    .any(|m| error.contains(m))
}

/// Knows every secret the panel stores, so that none can be sent.
pub(crate) fn scrubber(state: &AppState) -> ApiResult<Scrubber> {
    // Values that are public anyway. Hiding an app's own name would leave
    // the model unable to speak about it.
    let mut public: HashSet<String> = HashSet::new();
    for name in state.store.app_slugs()? {
        if let Some(row) = state.store.app(&name)? {
            for d in row.domains {
                public.insert(format!("https://{d}"));
                public.insert(format!("https://{d}/"));
                public.insert(d);
            }
        }
        public.insert(name);
    }
    let mut values = Vec::new();
    for (scope, name, sealed) in state.store.all_secrets()? {
        let plain = state.key.open(&scope, &name, &sealed)?;
        let Ok(text) = std::str::from_utf8(&plain) else {
            continue;
        };
        if public.contains(text.trim()) {
            continue;
        }
        values.push(Zeroizing::new(text.to_owned()));
        values.extend(inner_secrets(text));
    }
    Ok(Scrubber::new(values))
}

/// Passwords inside a stored value: `scheme://user:password@host`, and the
/// token in the `user:token` of a repository.
fn inner_secrets(text: &str) -> Vec<Zeroizing<String>> {
    let after_scheme = text.split_once("://").map(|(_, rest)| rest);
    let login = match after_scheme {
        Some(rest) => rest
            .split(['/', '?'])
            .next()
            .and_then(|a| a.rsplit_once('@'))
            .map(|(login, _)| login),
        None => Some(text),
    };
    login
        .and_then(|l| l.split_once(':'))
        .map(|(_, password)| Zeroizing::new(password.to_owned()))
        .into_iter()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passwords_inside_values_are_known_too() {
        let inner = |s| {
            inner_secrets(s)
                .iter()
                .map(|v| v.to_string())
                .collect::<Vec<_>>()
        };
        assert_eq!(inner("postgres://app:pa:ss@db:5432/x"), ["pa:ss"]);
        assert_eq!(inner("oauth2:glpat-abc"), ["glpat-abc"]);
        assert!(inner("https://example.com:8443/x").is_empty());
        assert!(inner("plain").is_empty());
    }

    #[test]
    fn an_unclear_dns_answer_is_not_a_missing_domain() {
        assert!(means_missing(
            "failed to lookup address information: Name or service not known"
        ));
        assert!(!means_missing(
            "failed to lookup address information: Temporary failure in name resolution"
        ));
    }
}
