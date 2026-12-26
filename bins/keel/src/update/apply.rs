//! Installing an unpacked release over a running Keelhost, and going back.
//!
//! The *new* release's `keel` runs [`apply`], so what an update does can
//! be fixed in the release that needs it:
//!
//! 1. copy every file the installer writes (`managed-paths`) into
//!    `previous/`, stop the panel and the helper, and copy the databases;
//! 2. run the new release's installer with `--update`;
//! 3. wait until the panel answers with the new version and the services
//!    that ran before run again;
//! 4. if any of that fails, [`roll_back`].
//!
//! App containers are never touched, and Caddy keeps serving them. The
//! copy stays for `keel update rollback` until the next update.

use std::path::Path;
use std::time::Duration;

use anyhow::{Context, ensure};

use super::host::Host;
use super::release::Version;
use super::saved::{
    Info, MANAGED_PATHS, PREVIOUS, changed, exists, parse_managed, put_back, put_databases_back,
    read_info, remove, same_structure, save, under, write_synced,
};

/// Exists from just before the installer runs until the update or the
/// rollback is finished, so an interrupted update is noticed.
pub(super) const PENDING: &str = "update.pending";
const UNITS: &str = "/etc/systemd/system/";
/// Comes with the first version that has the host firewall (ADR-0022).
const FIREWALL_UNIT: &str = "keelhost-hostfw.service";

/// Stopped for the update, in this order.
pub(super) const PANEL_UNITS: [&str; 2] = ["keelhost.service", "keelhost-helper.service"];
/// Must run after an update if they ran before it.
pub(super) const WATCHED_UNITS: [&str; 5] = [
    "docker.service",
    "keelhost-firewall.service",
    "caddy.service",
    "keelhost-helper.service",
    "keelhost.service",
];
const HEALTH_TRIES: u32 = 90;
const HEALTH_PAUSE: Duration = Duration::from_secs(1);
/// Seen healthy, then again after this long: a service that crashes and is
/// restarted by systemd is up only for a moment.
const SETTLE: Duration = Duration::from_secs(5);

/// Why [`roll_back`] runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Reason {
    /// The update failed a moment ago: everything goes back.
    Failed,
    /// The owner asked. Databases go back only if the update changed their
    /// structure, because that loses what was changed since.
    Asked,
}

/// Refuses when an earlier update was cut off, for example by a restart.
pub(crate) fn ensure_not_interrupted(host: &impl Host) -> anyhow::Result<()> {
    ensure!(
        !exists(&host.releases_dir().join(PENDING)),
        "the last update did not finish. Go back to the version before it first: \
         sudo keel update rollback"
    );
    Ok(())
}

/// Installs the unpacked release in `release` (see the module docs).
pub(crate) fn apply(host: &impl Host, release: &Path, to: Version) -> anyhow::Result<()> {
    ensure_not_interrupted(host)?;
    let from = host.installed_version();
    ensure!(
        from.unwrap_or(Version::ZERO) < to,
        "{to} is not newer than the installed version"
    );
    let text = std::fs::read_to_string(release.join(MANAGED_PATHS))
        .with_context(|| format!("reading {MANAGED_PATHS}"))?;
    let managed = parse_managed(&text)?;
    let from_name = from.map_or_else(|| "unknown".to_owned(), |v| v.to_string());

    host.out(&format!(
        "Saving version {from_name}, to go back to if needed."
    ));
    if let Err(e) = save(host, &managed, &from_name, to) {
        // Nothing was replaced yet; only the services may be down.
        let _ = std::fs::remove_file(host.releases_dir().join(PENDING));
        start_panel(host);
        return Err(e.context("the update stopped before it changed anything"));
    }

    host.out(&format!("Installing version {to}."));
    let result = host
        .run_installer(release)
        .and_then(|()| wait_healthy(host, Some(to), &read_info(host)?.running));
    let Err(e) = result else {
        remove(&host.releases_dir().join(PENDING))?;
        host.out(&format!("Keelhost {to} is running."));
        return Ok(());
    };

    host.out(&format!("The update failed: {e:#}"));
    host.out(&format!("Going back to version {from_name}."));
    roll_back(host, Reason::Failed).context(
        "going back failed too. Look at `journalctl -u keelhost -u keelhost-helper`, then \
         run: sudo keel update rollback",
    )?;
    Err(e.context(format!(
        "version {to} was not installed; {from_name} is running again"
    )))
}

/// Best effort, for when an update stopped before it changed anything.
fn start_panel(host: &impl Host) {
    if let Err(e) = host.systemctl(&["start", "keelhost-helper.service", "keelhost.service"]) {
        host.out(&format!("Could not start the panel again: {e:#}"));
    }
}

/// Waits until the panel answers (as `version`, if given) and every unit
/// in `running` is active.
fn wait_healthy(
    host: &impl Host,
    version: Option<Version>,
    running: &[String],
) -> anyhow::Result<()> {
    let problem = || -> Option<String> {
        if let Some(unit) = running.iter().find(|u| !host.is_active(u)) {
            return Some(format!("{unit} is not running"));
        }
        // The panel was off before the update, so it is left alone.
        if !running.iter().any(|u| u == "keelhost.service") {
            return None;
        }
        match (host.panel_version(), version) {
            (None, _) => Some("the panel does not answer".to_owned()),
            (Some(got), Some(want)) if got != want.to_string() => {
                Some(format!("the panel still runs version {got}"))
            }
            _ => None,
        }
    };
    let mut last = String::new();
    for _ in 0..HEALTH_TRIES {
        // systemd gave up on it, so waiting longer changes nothing.
        if let Some(unit) = running.iter().find(|u| host.has_failed(u)) {
            anyhow::bail!("{unit} does not start");
        }
        match problem() {
            Some(p) => last = p,
            None => {
                host.pause(SETTLE);
                match problem() {
                    Some(p) => last = p,
                    None => return Ok(()),
                }
            }
        }
        host.pause(HEALTH_PAUSE);
    }
    anyhow::bail!("{last}")
}

/// The version [`roll_back`] would put back.
pub(crate) fn previous(host: &impl Host) -> anyhow::Result<String> {
    Ok(read_info(host)?.from)
}

/// Puts the version before the last update back.
pub(crate) fn roll_back(host: &impl Host, reason: Reason) -> anyhow::Result<()> {
    let info = read_info(host)?;
    let releases = host.releases_dir();
    let previous = releases.join(PREVIOUS);
    // From here until the end, a cut-off run must be finished by another.
    write_synced(&releases.join(PENDING), info.to.as_bytes())?;
    host.systemctl(&[&["stop"], &PANEL_UNITS[..]].concat())?;

    let restore_databases = reason == Reason::Failed || !same_structure(host, &info)?;
    let docker = changed(host, &info, "/etc/docker/daemon.json")?;
    let caddy = changed(host, &info, "/usr/bin/caddy")?
        || changed(
            host,
            &info,
            "/etc/systemd/system/caddy.service.d/keelhost.conf",
        )?;

    remove_new_units(host, &info);
    for saved in &info.paths {
        let live = under(host.root(), &saved.path);
        if saved.existed {
            put_back(host, &under(&previous.join("files"), &saved.path), &live)?;
        } else {
            remove(&live)?;
        }
    }
    if restore_databases {
        put_databases_back(host, &previous.join("state"))?;
    }

    start_old_services(host, &info, docker, caddy)?;
    // The version before the first update may not know `keel version`, so
    // any answer from the panel is enough then.
    wait_healthy(host, info.from.parse().ok(), &info.running)?;
    remove(&releases.join(PENDING))?;
    // Going back works once; keeping the copy would offer it again.
    remove(&previous)?;
    host.out(&format!("Keelhost {} is running again.", info.from));
    Ok(())
}

/// Starts what ran before the update. Docker and Caddy only restart when
/// their files went back.
fn start_old_services(
    host: &impl Host,
    info: &Info,
    docker: bool,
    caddy: bool,
) -> anyhow::Result<()> {
    host.systemctl(&["daemon-reload"])?;
    // Kernel settings of the old version; harmless if nothing changed.
    let _ = host.systemctl(&["restart", "systemd-sysctl.service"]);
    // A panel that kept crashing used up its start attempts.
    let _ = host.systemctl(&[&["reset-failed"], &WATCHED_UNITS[..]].concat());
    let ran = |unit: &str| info.running.iter().any(|u| u == unit);
    if docker && ran("docker.service") {
        host.systemctl(&["restart", "docker.service"])?;
    }
    if caddy && ran("caddy.service") {
        host.systemctl(&["restart", "caddy.service"])?;
    }
    for unit in [
        "keelhost-firewall.service",
        "keelhost-helper.service",
        "keelhost.service",
    ] {
        if ran(unit) {
            host.systemctl(&["restart", unit])?;
        }
    }
    Ok(())
}

/// Disables units the new version brought, before their files go.
fn remove_new_units(host: &impl Host, info: &Info) {
    for saved in info.paths.iter().filter(|s| !s.existed) {
        let unit = saved
            .path
            .strip_prefix(UNITS)
            .filter(|name| !name.contains('/'));
        if let Some(unit) = unit
            && exists(&under(host.root(), &saved.path))
            && let Err(e) = host.systemctl(&["disable", "--now", unit])
        {
            host.out(&format!("Could not turn off {unit}: {e:#}"));
        }
        // Stopping the unit keeps the rules, and the old version could
        // neither change nor remove them.
        if unit == Some(FIREWALL_UNIT) {
            match host.unload_firewall() {
                Ok(false) => {}
                Ok(true) => host.out(
                    "The host firewall is off: the old version does not have it. \
                     Its rules come back with the next update.",
                ),
                Err(e) => host.out(&format!(
                    "Could not turn off the host firewall: {e:#}. \
                     Run: sudo nft delete table inet keelhost"
                )),
            }
        }
    }
}
