//! Basic alert rules from the blueprint: disk over 85 %, memory high for a
//! while, an app that stops answering, restart loops, OOM kills, and a
//! container pinned near its CPU limit for 10 minutes, and an app volume
//! that is nearly full.
//!
//! The [`Evaluator`] is a state machine: it returns a [`Signal`] only when
//! an alert opens or resolves, never on every sample.

use std::collections::{BTreeSet, HashMap, VecDeque};

use serde::{Deserialize, Serialize};

use crate::VolumeUsage;
use crate::container::ContainerSample;
use crate::host::HostSample;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Thresholds {
    pub disk_pct: f64,
    pub mem_pct: f64,
    /// Memory must stay above `mem_pct` this long (seconds).
    pub mem_for_secs: i64,
    /// Percent of the container's own CPU limit.
    pub cpu_of_limit_pct: f64,
    pub cpu_for_secs: i64,
    /// Consecutive failed probes before an app counts as down.
    pub probe_failures: u32,
    /// Restarts within `restart_window_secs` that count as a loop.
    pub restarts: u32,
    pub restart_window_secs: i64,
    /// Percent of an app volume in use.
    pub volume_pct: f64,
}

impl Default for Thresholds {
    fn default() -> Self {
        Self {
            disk_pct: 85.0,
            mem_pct: 90.0,
            mem_for_secs: 300,
            cpu_of_limit_pct: 90.0,
            cpu_for_secs: 600,
            probe_failures: 3,
            restarts: 3,
            restart_window_secs: 600,
            volume_pct: 90.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AlertKind {
    DiskFull,
    MemoryHigh,
    AppDown,
    RestartLoop,
    OomKilled,
    CpuHigh,
    VolumeFull,
    /// Raised by the task scheduler, not by the [`Evaluator`].
    TaskFailed,
    DatabaseDown,
    CacheDown,
}

impl AlertKind {
    pub fn as_str(self) -> &'static str {
        match self {
            AlertKind::DiskFull => "disk_full",
            AlertKind::MemoryHigh => "memory_high",
            AlertKind::AppDown => "app_down",
            AlertKind::RestartLoop => "restart_loop",
            AlertKind::OomKilled => "oom_killed",
            AlertKind::CpuHigh => "cpu_high",
            AlertKind::VolumeFull => "volume_full",
            AlertKind::TaskFailed => "task_failed",
            AlertKind::DatabaseDown => "database_down",
            AlertKind::CacheDown => "cache_down",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        [
            AlertKind::DiskFull,
            AlertKind::MemoryHigh,
            AlertKind::AppDown,
            AlertKind::RestartLoop,
            AlertKind::OomKilled,
            AlertKind::CpuHigh,
            AlertKind::VolumeFull,
            AlertKind::TaskFailed,
            AlertKind::DatabaseDown,
            AlertKind::CacheDown,
        ]
        .into_iter()
        .find(|k| k.as_str() == s)
    }

    fn per_app(self) -> bool {
        !matches!(self, AlertKind::DiskFull | AlertKind::MemoryHigh)
    }
}

/// An alert opening (`firing`) or resolving.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signal {
    /// Stable identity: the kind, plus `:<app>` for per-app alerts.
    pub key: String,
    pub kind: AlertKind,
    /// The app, or `host`.
    pub subject: String,
    pub firing: bool,
    pub message: String,
}

/// Follows the app's name in alerts about its database's volume.
const DATABASE_SUBJECT: &str = "/database";

pub fn alert_key(kind: AlertKind, app: Option<&str>) -> String {
    match app {
        Some(a) => format!("{}:{a}", kind.as_str()),
        None => kind.as_str().to_owned(),
    }
}

#[derive(Debug, Default)]
pub struct Evaluator {
    th: Thresholds,
    open: BTreeSet<String>,
    mem_since: Option<i64>,
    cpu_since: HashMap<String, i64>,
    probe_fails: HashMap<String, u32>,
    database_fails: HashMap<String, u32>,
    cache_fails: HashMap<String, u32>,
    /// (time, restart count) per app, oldest first.
    restarts: HashMap<String, VecDeque<(i64, u32)>>,
}

impl Evaluator {
    /// `open` are the keys of alerts already open (from the database), so
    /// a restart of the panel neither duplicates nor forgets them.
    pub fn new(th: Thresholds, open: impl IntoIterator<Item = String>) -> Self {
        Self {
            th,
            open: open.into_iter().collect(),
            ..Self::default()
        }
    }

    fn set(
        &mut self,
        kind: AlertKind,
        app: Option<&str>,
        firing: bool,
        message: impl FnOnce() -> String,
    ) -> Option<Signal> {
        let key = alert_key(kind, app);
        let changed = if firing {
            self.open.insert(key.clone())
        } else {
            self.open.remove(&key)
        };
        changed.then(|| Signal {
            key,
            kind,
            subject: app.unwrap_or("host").to_owned(),
            firing,
            message: message(),
        })
    }

    pub fn host(&mut self, s: &HostSample) -> Vec<Signal> {
        let th = self.th;
        let mut out = Vec::new();
        let disk = s.disk_pct();
        out.extend(
            self.set(AlertKind::DiskFull, None, disk > self.th.disk_pct, || {
                format!("Disk is {disk:.0}% full")
            }),
        );
        let mem = s.mem_pct();
        let high_since = if mem > self.th.mem_pct {
            *self.mem_since.get_or_insert(s.at)
        } else {
            self.mem_since = None;
            s.at
        };
        let firing = self.mem_since.is_some() && s.at - high_since >= self.th.mem_for_secs;
        let resolve_or_fire = firing || self.mem_since.is_none();
        if resolve_or_fire {
            out.extend(self.set(AlertKind::MemoryHigh, None, firing, || {
                format!(
                    "Memory has been above {:.0}% for {} minutes ({mem:.0}% now)",
                    th.mem_pct,
                    th.mem_for_secs / 60
                )
            }));
        }
        out
    }

    /// `cpu_limit_cores` maps app → its CPU limit in cores.
    pub fn containers(
        &mut self,
        at: i64,
        samples: &[ContainerSample],
        cpu_limit_cores: &HashMap<String, f64>,
    ) -> Vec<Signal> {
        let th = self.th;
        let mut out = Vec::new();
        for s in samples {
            let app = s.app.as_str();
            out.extend(self.set(AlertKind::OomKilled, Some(app), s.oom_killed, || {
                format!("{app} was killed for running out of memory")
            }));

            let window = self.restarts.entry(s.app.clone()).or_default();
            window.push_back((at, s.restart_count));
            while window
                .front()
                .is_some_and(|&(t, _)| at - t > self.th.restart_window_secs)
            {
                window.pop_front();
            }
            let first = window.front().map_or(s.restart_count, |&(_, c)| c);
            let restarts = s.restart_count.saturating_sub(first);
            out.extend(self.set(
                AlertKind::RestartLoop,
                Some(app),
                restarts >= self.th.restarts,
                || {
                    format!(
                        "{app} restarted {restarts} times in {} minutes",
                        th.restart_window_secs / 60
                    )
                },
            ));

            let limit = cpu_limit_cores.get(app).copied().unwrap_or(0.0);
            let over = limit > 0.0 && s.cpu_pct >= limit * 100.0 * self.th.cpu_of_limit_pct / 100.0;
            let since = if over {
                *self.cpu_since.entry(s.app.clone()).or_insert(at)
            } else {
                self.cpu_since.remove(app);
                at
            };
            let firing = over && at - since >= self.th.cpu_for_secs;
            if firing || !over {
                out.extend(self.set(AlertKind::CpuHigh, Some(app), firing, || {
                    format!(
                        "{app} has used over {:.0}% of its CPU limit for {} minutes",
                        th.cpu_of_limit_pct,
                        th.cpu_for_secs / 60
                    )
                }));
            }
        }
        out
    }

    /// One uptime probe result for an app.
    pub fn probe(&mut self, app: &str, ok: bool, detail: &str) -> Vec<Signal> {
        self.check(AlertKind::AppDown, app, ok, detail)
    }

    /// Whether an app's database answered.
    pub fn database(&mut self, app: &str, ok: bool, detail: &str) -> Vec<Signal> {
        self.check(AlertKind::DatabaseDown, app, ok, detail)
    }

    /// Whether an app's Redis answered.
    pub fn cache(&mut self, app: &str, ok: bool, detail: &str) -> Vec<Signal> {
        self.check(AlertKind::CacheDown, app, ok, detail)
    }

    /// Resolves alerts of databases that should no longer run.
    pub fn retain_databases(&mut self, apps: &BTreeSet<String>) -> Vec<Signal> {
        self.database_fails.retain(|a, _| apps.contains(a));
        self.retain(AlertKind::DatabaseDown, "database", apps)
    }

    /// The same for Redis.
    pub fn retain_caches(&mut self, apps: &BTreeSet<String>) -> Vec<Signal> {
        self.cache_fails.retain(|a, _| apps.contains(a));
        self.retain(AlertKind::CacheDown, "Redis", apps)
    }

    fn retain(&mut self, kind: AlertKind, what: &str, apps: &BTreeSet<String>) -> Vec<Signal> {
        let prefix = alert_key(kind, Some(""));
        let stale: Vec<String> = self
            .open
            .iter()
            .filter_map(|key| key.strip_prefix(&prefix))
            .filter(|app| !apps.contains(*app))
            .map(str::to_owned)
            .collect();
        stale
            .into_iter()
            .filter_map(|app| {
                self.set(kind, Some(&app), false, || {
                    format!("the {what} of {app} was removed")
                })
            })
            .collect()
    }

    fn check(&mut self, kind: AlertKind, app: &str, ok: bool, detail: &str) -> Vec<Signal> {
        let (fails, what) = match kind {
            AlertKind::DatabaseDown => (&mut self.database_fails, format!("the database of {app}")),
            AlertKind::CacheDown => (&mut self.cache_fails, format!("the Redis of {app}")),
            _ => (&mut self.probe_fails, app.to_owned()),
        };
        let fails = fails.entry(app.to_owned()).or_insert(0);
        *fails = if ok { 0 } else { fails.saturating_add(1) };
        let down = *fails >= self.th.probe_failures;
        if !ok && !down {
            return Vec::new();
        }
        let n = *fails;
        self.set(kind, Some(app), down, || {
            if ok {
                format!("{what} answers again")
            } else {
                format!("{what} did not answer {n} checks in a row: {detail}")
            }
        })
        .into_iter()
        .collect()
    }

    /// The owner stopped the app: resolves what only a running app can
    /// raise and forgets its counts. A full volume stays full.
    pub fn stopped(&mut self, app: &str) -> Vec<Signal> {
        self.probe_fails.remove(app);
        self.restarts.remove(app);
        self.cpu_since.remove(app);
        [
            AlertKind::AppDown,
            AlertKind::RestartLoop,
            AlertKind::OomKilled,
            AlertKind::CpuHigh,
        ]
        .into_iter()
        .filter_map(|kind| self.set(kind, Some(app), false, || format!("{app} was stopped")))
        .collect()
    }

    /// Volume usage for every app volume the helper reported. A volume
    /// that is not mounted keeps its alert as it was: its usage is unknown.
    pub fn volumes(&mut self, usage: &[VolumeUsage]) -> Vec<Signal> {
        let limit = self.th.volume_pct;
        usage
            .iter()
            .filter_map(|v| {
                let pct = v.used_pct()?;
                let app = v.app.as_str();
                let (subject, what) = if v.database {
                    (format!("{app}{DATABASE_SUBJECT}"), "database volume")
                } else {
                    (app.to_owned(), "volume")
                };
                self.set(AlertKind::VolumeFull, Some(&subject), pct >= limit, || {
                    if pct >= limit {
                        format!("the {what} of {app} is {pct:.0}% full")
                    } else {
                        format!("the {what} of {app} is back to {pct:.0}%")
                    }
                })
            })
            .collect()
    }

    /// Resolves per-app alerts for apps that no longer exist and drops
    /// their state.
    pub fn retain_apps(&mut self, apps: &BTreeSet<String>) -> Vec<Signal> {
        self.probe_fails.retain(|a, _| apps.contains(a));
        self.restarts.retain(|a, _| apps.contains(a));
        self.cpu_since.retain(|a, _| apps.contains(a));
        let stale: Vec<(AlertKind, String)> = self
            .open
            .iter()
            .filter_map(|key| {
                let (kind, app) = key.split_once(':')?;
                let kind = AlertKind::parse(kind)?;
                let owner = app.strip_suffix(DATABASE_SUBJECT).unwrap_or(app);
                (kind.per_app() && !apps.contains(owner)).then(|| (kind, app.to_owned()))
            })
            .collect();
        stale
            .into_iter()
            .filter_map(|(kind, app)| {
                self.set(kind, Some(&app), false, || format!("{app} was removed"))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host(at: i64, mem_used: u64, disk_used: u64) -> HostSample {
        HostSample {
            at,
            cpu_pct: 0.0,
            load1: 0.0,
            mem_used,
            mem_total: 100,
            swap_used: 0,
            disk_used,
            disk_total: 100,
            net_rx_bytes: 0,
            net_tx_bytes: 0,
        }
    }

    fn container(app: &str, cpu_pct: f64, restarts: u32, oom: bool) -> ContainerSample {
        ContainerSample {
            app: app.into(),
            deployment: 1,
            state: "running".into(),
            restart_count: restarts,
            oom_killed: oom,
            cpu_pct,
            mem_bytes: 0,
            mem_limit_bytes: 0,
            net_rx_bytes: 0,
            net_tx_bytes: 0,
            blk_read_bytes: 0,
            blk_write_bytes: 0,
            pids: 1,
        }
    }

    fn keys(signals: &[Signal]) -> Vec<(String, bool)> {
        signals.iter().map(|s| (s.key.clone(), s.firing)).collect()
    }

    fn volume(app: &str, used: Option<u64>) -> VolumeUsage {
        VolumeUsage {
            app: app.into(),
            database: false,
            size_bytes: 1000,
            mounted: used.is_some(),
            used_bytes: used,
        }
    }

    #[test]
    fn volume_full_opens_and_resolves_once() {
        let mut e = Evaluator::new(Thresholds::default(), []);
        assert!(e.volumes(&[volume("blog", Some(500))]).is_empty());
        let s = e.volumes(&[volume("blog", Some(950)), volume("shop", Some(10))]);
        assert_eq!(keys(&s), vec![("volume_full:blog".into(), true)]);
        assert!(e.volumes(&[volume("blog", Some(960))]).is_empty());
        // Unmounted: usage unknown, the alert stays as it is.
        assert!(e.volumes(&[volume("blog", None)]).is_empty());
        let s = e.volumes(&[volume("blog", Some(100))]);
        assert_eq!(keys(&s), vec![("volume_full:blog".into(), false)]);
        assert_eq!(AlertKind::parse("volume_full"), Some(AlertKind::VolumeFull));
    }

    #[test]
    fn a_database_has_alerts_of_its_own() {
        let mut e = Evaluator::new(Thresholds::default(), []);
        let mut db = volume("blog", Some(950));
        db.database = true;
        let s = e.volumes(&[volume("blog", Some(10)), db]);
        assert_eq!(keys(&s), vec![("volume_full:blog/database".into(), true)]);
        for _ in 0..10 {
            e.database("blog", false, "exited");
        }
        assert!(e.open.contains("database_down:blog"));
        assert!(!e.open.contains("app_down:blog"));
        let apps = BTreeSet::from(["blog".to_owned()]);
        assert!(e.retain_apps(&apps).is_empty(), "the app is still there");
        assert!(e.retain_databases(&apps).is_empty());
        let s = e.retain_databases(&BTreeSet::new());
        assert_eq!(keys(&s), vec![("database_down:blog".into(), false)]);
        let s = e.retain_apps(&BTreeSet::new());
        assert_eq!(keys(&s), vec![("volume_full:blog/database".into(), false)]);
    }

    #[test]
    fn disk_fires_once_and_resolves() {
        let mut e = Evaluator::new(Thresholds::default(), []);
        assert_eq!(
            keys(&e.host(&host(0, 10, 86))),
            [("disk_full".into(), true)]
        );
        assert!(e.host(&host(5, 10, 90)).is_empty());
        assert_eq!(
            keys(&e.host(&host(10, 10, 50))),
            [("disk_full".into(), false)]
        );
    }

    #[test]
    fn memory_must_stay_high_for_five_minutes() {
        let mut e = Evaluator::new(Thresholds::default(), []);
        assert!(e.host(&host(0, 95, 0)).is_empty());
        assert!(e.host(&host(299, 95, 0)).is_empty());
        assert_eq!(
            keys(&e.host(&host(300, 95, 0))),
            [("memory_high".into(), true)]
        );
        assert!(e.host(&host(305, 95, 0)).is_empty());
        assert_eq!(
            keys(&e.host(&host(310, 50, 0))),
            [("memory_high".into(), false)]
        );
        // A dip resets the timer.
        assert!(e.host(&host(400, 95, 0)).is_empty());
        assert!(e.host(&host(500, 50, 0)).is_empty());
        assert!(e.host(&host(650, 95, 0)).is_empty());
    }

    #[test]
    fn stopping_an_app_resolves_its_runtime_alerts_only() {
        let mut e = Evaluator::new(Thresholds::default(), Vec::new());
        for _ in 0..3 {
            e.probe("blog", false, "refused");
        }
        e.volumes(&[VolumeUsage {
            database: false,
            app: "blog".into(),
            size_bytes: 100,
            mounted: true,
            used_bytes: Some(99),
        }]);
        assert_eq!(keys(&e.stopped("blog")), [("app_down:blog".into(), false)]);
        assert!(e.stopped("blog").is_empty());
        // Counting starts over once it runs again.
        assert!(e.probe("blog", false, "refused").is_empty());
    }

    #[test]
    fn app_down_after_three_failed_probes() {
        let mut e = Evaluator::new(Thresholds::default(), []);
        assert!(e.probe("blog", false, "refused").is_empty());
        assert!(e.probe("blog", false, "refused").is_empty());
        let s = e.probe("blog", false, "refused");
        assert_eq!(keys(&s), [("app_down:blog".into(), true)]);
        assert_eq!(
            s[0].message,
            "blog did not answer 3 checks in a row: refused"
        );
        assert!(e.probe("blog", false, "refused").is_empty());
        assert_eq!(
            keys(&e.probe("blog", true, "")),
            [("app_down:blog".into(), false)]
        );
        assert!(e.probe("blog", true, "").is_empty());
    }

    #[test]
    fn restart_loop_oom_and_cpu() {
        let mut e = Evaluator::new(Thresholds::default(), []);
        let limits = HashMap::from([("blog".to_owned(), 0.5)]);
        assert!(
            e.containers(0, &[container("blog", 46.0, 1, false)], &limits)
                .is_empty()
        );
        assert!(
            e.containers(60, &[container("blog", 46.0, 3, false)], &limits)
                .is_empty()
        );
        let s = e.containers(120, &[container("blog", 46.0, 4, true)], &limits);
        assert_eq!(
            keys(&s),
            [
                ("oom_killed:blog".into(), true),
                ("restart_loop:blog".into(), true)
            ]
        );
        let s = e.containers(600, &[container("blog", 46.0, 4, false)], &limits);
        assert_eq!(
            keys(&s),
            [
                ("oom_killed:blog".into(), false),
                ("cpu_high:blog".into(), true)
            ]
        );
        // No new restarts for longer than the window.
        let s = e.containers(800, &[container("blog", 10.0, 4, false)], &limits);
        assert_eq!(
            keys(&s),
            [
                ("restart_loop:blog".into(), false),
                ("cpu_high:blog".into(), false)
            ]
        );
    }

    #[test]
    fn no_cpu_alert_without_a_limit() {
        let mut e = Evaluator::new(Thresholds::default(), []);
        for t in (0..=1200).step_by(10) {
            assert!(
                e.containers(t, &[container("x", 400.0, 0, false)], &HashMap::new())
                    .is_empty()
            );
        }
    }

    #[test]
    fn open_alerts_survive_a_restart_and_removed_apps_resolve() {
        let mut e = Evaluator::new(
            Thresholds::default(),
            ["app_down:blog".to_owned(), "disk_full".to_owned()],
        );
        assert!(e.probe("blog", false, "x").is_empty());
        let s = e.retain_apps(&BTreeSet::new());
        assert_eq!(keys(&s), [("app_down:blog".into(), false)]);
        assert_eq!(keys(&e.host(&host(0, 0, 0))), [("disk_full".into(), false)]);
    }
}
