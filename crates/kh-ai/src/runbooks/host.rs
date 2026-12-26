//! Runbooks about the server itself.

use super::{Finding, Notes, Severity};
use crate::facts::{HostFacts, Snapshot};

/// The monitor samples every 5 to 10 seconds; this much silence is a fault.
const STALE_SECS: i64 = 5 * 60;
/// The thresholds of the `disk_full` and `memory_high` alerts.
const DISK_PCT: f64 = 85.0;
const MEM_PCT: f64 = 90.0;

pub(super) fn examine(s: &Snapshot, notes: &mut Notes) {
    match &s.host {
        Some(h) if s.now - h.at <= STALE_SECS => {
            disk(h, notes);
            memory(s, h, notes);
        }
        _ => notes.add(
            Finding::new(
                "monitoring_stopped",
                Severity::Warning,
                None,
                "There are no recent measurements",
                "The panel has not measured this server in the last five minutes, so the rest of this check may be out of date.",
            )
            .advise("If the panel started just now, wait a minute and check again.")
            .advise("Otherwise look at `systemctl status keelhost keelhost-helper` on the server."),
            "host",
            &[],
        ),
    }
    if s.focus.is_none() {
        backups(s, notes);
    }
}

fn disk(h: &HostFacts, notes: &mut Notes) {
    let pct = h.disk_pct();
    if pct <= DISK_PCT {
        return;
    }
    let severity = if pct >= 95.0 {
        Severity::Critical
    } else {
        Severity::Warning
    };
    notes.add(
        Finding::new(
            "disk_full",
            severity,
            None,
            format!("The disk is {pct:.0}% full"),
            "Deploys, databases and backups fail when it runs out.",
        )
        .advise("Old images are the usual cause: every deploy leaves one behind. `docker image prune -a` on the server removes those no container uses. Rolling back to a version built from Git needs its image, so keep the ones you may want.")
        .advise("Look under Volumes for data of apps you have deleted. It stays until you remove it on the server."),
        "host",
        &["disk_full"],
    );
}

fn memory(s: &Snapshot, h: &HostFacts, notes: &mut Notes) {
    let pct = h.mem_pct();
    if pct <= MEM_PCT {
        return;
    }
    let limits: u64 = s
        .apps
        .iter()
        .filter(|a| a.live.is_some() && !a.stopped)
        .map(|a| u64::from(a.memory_mib))
        .sum();
    notes.add(
        Finding::new(
            "memory_high",
            Severity::Warning,
            None,
            format!("Memory is {pct:.0}% in use"),
            format!(
                "The running apps may use up to {limits} MiB together, and the server has {} MiB.",
                h.mem_total >> 20
            ),
        )
        .advise("The dashboard shows which app uses the most. Lower its limit, stop an app you do not need, or move to a larger server."),
        "host",
        &["memory_high"],
    );
}

fn backups(s: &Snapshot, notes: &mut Notes) {
    if let Some(error) = &s.backup.last_error {
        notes.add(
            Finding::new(
                "backup_failed",
                Severity::Warning,
                None,
                "The last off-site backup failed",
                error.clone(),
            )
            .advise("Check the bucket and its keys under Backups, then run a backup by hand."),
            "Backups",
            &["backup_failed"],
        );
    } else if !s.backup.configured && !s.apps.is_empty() {
        notes.add(
            Finding::new(
                "no_backups",
                Severity::Info,
                None,
                "There is no off-site backup",
                "If this server is lost, so are its settings and databases.",
            )
            .advise("Set up an S3 or R2 bucket under Backups."),
            "Backups",
            &[],
        );
    }
}
