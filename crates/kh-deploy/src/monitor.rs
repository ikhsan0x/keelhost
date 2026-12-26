//! The monitor loop: host samples every 5 s, container stats every 10 s
//! (through the helper's read-only `docker.stats`), uptime probes every
//! 30 s, app volume usage every minute (`volume.list`), and an hourly
//! prune of `metrics.db`. Alert rules run on every
//! sample; an alert that opens or resolves is stored, audited and sent to
//! the configured webhook.

use std::collections::{BTreeSet, HashMap};
use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, Instant};

use kh_metrics::{
    ContainerRates, ContainerReading, Evaluator, HostCollector, ProbeResult, Signal, Thresholds,
    VolumeUsage,
};
use kh_protocol::{
    AppName, AppRef, ContainerSample as Wire, ContainerState, ErrorCode, OkDetail, Operation,
    VolumeKind,
};
use kh_secrets::MasterKey;
use kh_store::{MetricsDb, Store};
use tokio::sync::Notify;

use crate::helper::{Helper, HelperError};
use crate::notify::{self, WebhookError};
use crate::probe::check_once;

/// Where the alert webhook URL is kept, sealed like any other secret.
pub const WEBHOOK_SCOPE: &str = "system";
pub const WEBHOOK_NAME: &str = "alerts.webhook_url";

#[derive(Debug, Clone)]
pub struct MonitorConfig {
    pub host_every: Duration,
    pub containers_every: Duration,
    pub probes_every: Duration,
    pub volumes_every: Duration,
    pub prune_every: Duration,
    /// Samples older than this are deleted.
    pub retention: Duration,
    pub thresholds: Thresholds,
    /// Has the volumes looked at right away, after one changed.
    pub volumes_changed: Arc<Notify>,
}

impl Default for MonitorConfig {
    fn default() -> Self {
        Self {
            host_every: Duration::from_secs(5),
            containers_every: Duration::from_secs(10),
            probes_every: Duration::from_secs(30),
            volumes_every: Duration::from_secs(60),
            prune_every: Duration::from_secs(3600),
            retention: Duration::from_secs(7 * 24 * 3600),
            thresholds: Thresholds::default(),
            volumes_changed: Arc::new(Notify::new()),
        }
    }
}

impl MonitorConfig {
    /// Halves the sampling rate for hosts with 1 GB of memory or less.
    pub fn low_memory(mut self) -> Self {
        self.host_every = Duration::from_secs(10);
        self.containers_every = Duration::from_secs(20);
        self
    }
}

#[derive(Debug, thiserror::Error)]
pub enum MonitorError {
    #[error(transparent)]
    Store(#[from] kh_store::StoreError),
    #[error(transparent)]
    Metrics(#[from] kh_metrics::MetricsError),
    #[error(transparent)]
    Helper(#[from] HelperError),
    #[error("unexpected helper answer to {0}")]
    UnexpectedAnswer(&'static str),
}

/// Sends an alert somewhere. The production notifier posts to the webhook.
pub trait Notifier: Send + Sync + 'static {
    fn notify(&self, signal: &Signal, at: i64) -> impl Future<Output = ()> + Send;
}

/// Posts to the webhook stored under [`WEBHOOK_SCOPE`]/[`WEBHOOK_NAME`],
/// if one is set. Failures are logged without the URL.
pub struct WebhookNotifier {
    pub store: Arc<Store>,
    pub key: Arc<MasterKey>,
}

impl std::fmt::Debug for WebhookNotifier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("WebhookNotifier")
    }
}

impl WebhookNotifier {
    fn url(&self) -> Option<String> {
        let sealed = self.store.secret(WEBHOOK_SCOPE, WEBHOOK_NAME).ok()??;
        let plain = self.key.open(WEBHOOK_SCOPE, WEBHOOK_NAME, &sealed).ok()?;
        String::from_utf8(plain.to_vec()).ok()
    }

    /// Sends one message now; used by the "send test" button too.
    pub async fn send(&self, signal: &Signal, at: i64) -> Result<bool, WebhookError> {
        let Some(url) = self.url() else {
            return Ok(false);
        };
        notify::post_webhook(&url, &notify::payload(signal, at)).await?;
        Ok(true)
    }

    /// Passes on something the owner should know that is not an alert, such
    /// as a new passkey. Does nothing without a webhook.
    pub async fn notice(&self, message: &str, at: i64) {
        let Some(url) = self.url() else {
            return;
        };
        if let Err(e) = notify::post_webhook(&url, &notify::notice(message, at)).await {
            tracing::warn!(error = %e, "account notice was not delivered");
        }
    }
}

impl Notifier for WebhookNotifier {
    async fn notify(&self, signal: &Signal, at: i64) {
        if let Err(e) = self.send(signal, at).await {
            tracing::warn!(alert = %signal.key, error = %e, "alert webhook failed");
        }
    }
}

pub struct Monitor<H, N> {
    pub store: Arc<Store>,
    pub metrics: Arc<MetricsDb>,
    pub helper: Arc<H>,
    pub notifier: Arc<N>,
    pub clock: Arc<dyn Fn() -> i64 + Send + Sync>,
    pub config: MonitorConfig,
    host: HostCollector,
    rates: ContainerRates,
    eval: Evaluator,
}

impl<H, N> std::fmt::Debug for Monitor<H, N> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Monitor")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

fn state_name(state: ContainerState) -> &'static str {
    match state {
        ContainerState::Created => "created",
        ContainerState::Running => "running",
        ContainerState::Restarting => "restarting",
        ContainerState::Paused => "paused",
        ContainerState::Exited => "exited",
        ContainerState::Dead => "dead",
        ContainerState::Missing => "missing",
        ContainerState::Other => "other",
    }
}

fn reading(w: Wire) -> ContainerReading {
    let state = state_name(w.state);
    ContainerReading {
        app: w.app.as_str().to_owned(),
        deployment: w.deployment,
        state: state.to_owned(),
        restart_count: w.restart_count,
        oom_killed: w.oom_killed,
        cpu_ns: w.cpu_ns,
        mem_bytes: w.mem_bytes,
        mem_limit_bytes: w.mem_limit_bytes,
        net_rx_bytes: w.net_rx_bytes,
        net_tx_bytes: w.net_tx_bytes,
        blk_read_bytes: w.blk_read_bytes,
        blk_write_bytes: w.blk_write_bytes,
        pids: w.pids,
    }
}

impl<H: Helper, N: Notifier> Monitor<H, N> {
    pub fn new(
        store: Arc<Store>,
        metrics: Arc<MetricsDb>,
        helper: Arc<H>,
        notifier: Arc<N>,
        clock: Arc<dyn Fn() -> i64 + Send + Sync>,
        config: MonitorConfig,
        host: HostCollector,
    ) -> Result<Self, MonitorError> {
        let eval = Evaluator::new(config.thresholds, store.open_alert_keys()?);
        Ok(Self {
            store,
            metrics,
            helper,
            notifier,
            clock,
            config,
            host,
            rates: ContainerRates::default(),
            eval,
        })
    }

    async fn apply(&self, signals: Vec<Signal>) -> Result<(), MonitorError> {
        let now = (self.clock)();
        for s in signals {
            let changed = if s.firing {
                self.store
                    .open_alert(&s.key, s.kind.as_str(), &s.subject, &s.message, now)?
                    .is_some()
            } else {
                self.store.resolve_alert(&s.key, &s.message, now)?.is_some()
            };
            if changed {
                tracing::info!(alert = %s.key, firing = s.firing, "{}", s.message);
                self.notifier.notify(&s, now).await;
            }
        }
        Ok(())
    }

    pub async fn host_tick(&mut self) -> Result<(), MonitorError> {
        let sample = self.host.sample((self.clock)())?;
        self.metrics.insert_host(&sample)?;
        let signals = self.eval.host(&sample);
        self.apply(signals).await
    }

    pub async fn containers_tick(&mut self) -> Result<(), MonitorError> {
        let OkDetail::ContainerStats {
            containers,
            truncated,
        } = self.helper.call(Operation::DockerStats).await?
        else {
            return Err(MonitorError::UnexpectedAnswer("docker.stats"));
        };
        if truncated {
            tracing::warn!("more managed containers than one stats answer holds");
        }
        let at = (self.clock)();
        let samples = self
            .rates
            .sample(at, containers.into_iter().map(reading).collect());
        self.metrics.insert_containers(at, &samples)?;
        let mut limits = HashMap::new();
        let mut stopped = BTreeSet::new();
        for slug in self.store.app_slugs()? {
            if let Some(app) = self.store.app(&slug)? {
                if app.stopped {
                    stopped.insert(slug.clone());
                }
                limits.insert(slug, f64::from(app.limits.cpu_millis) / 1000.0);
            }
        }
        // A stopped container still reports how it ended; that is no alert.
        let running: Vec<_> = samples
            .into_iter()
            .filter(|s| !stopped.contains(&s.app))
            .collect();
        let mut signals = self.eval.containers(at, &running, &limits);
        signals.extend(self.eval.retain_apps(&limits.keys().cloned().collect()));
        self.apply(signals).await
    }

    /// Probes the live deployment of every app over its loopback port,
    /// except the ones their owner stopped.
    pub async fn probes_tick(&mut self) -> Result<(), MonitorError> {
        let mut results = Vec::new();
        let mut signals = Vec::new();
        let mut apps = BTreeSet::new();
        for slug in self.store.app_slugs()? {
            apps.insert(slug.clone());
            if self.store.app(&slug)?.is_some_and(|a| a.stopped) {
                signals.extend(self.eval.stopped(&slug));
                continue;
            }
            let Some(port) = self.store.live_deployment(&slug)?.and_then(|d| d.host_port) else {
                continue;
            };
            let started = Instant::now();
            let (status, outcome) = check_once(port).await;
            // Stopped while the check was under way: its failure says nothing.
            if self.store.app(&slug)?.is_none_or(|a| a.stopped) {
                continue;
            }
            let latency_ms = u32::try_from(started.elapsed().as_millis()).unwrap_or(u32::MAX);
            results.push(ProbeResult {
                app: slug,
                ok: outcome.is_ok(),
                status,
                latency_ms,
                error: outcome.err(),
            });
        }
        self.metrics.insert_probes((self.clock)(), &results)?;
        for r in &results {
            signals.extend(
                self.eval
                    .probe(&r.app, r.ok, r.error.as_deref().unwrap_or("")),
            );
        }
        signals.extend(self.eval.retain_apps(&apps));
        self.apply(signals).await
    }

    /// Asks about every database and Redis that should run.
    pub async fn databases_tick(&mut self) -> Result<(), MonitorError> {
        let databases: BTreeSet<String> = self.store.started_databases()?.into_iter().collect();
        let caches: BTreeSet<String> = self.store.started_caches()?.into_iter().collect();
        let mut signals = self.eval.retain_databases(&databases);
        signals.extend(self.eval.retain_caches(&caches));
        for slug in &databases {
            if let Some((ready, detail)) = self.ask(slug, Operation::DatabaseStatus).await? {
                signals.extend(self.eval.database(slug, ready, &detail));
            }
        }
        for slug in &caches {
            if let Some((ready, detail)) = self.ask(slug, Operation::CacheStatus).await? {
                signals.extend(self.eval.cache(slug, ready, &detail));
            }
        }
        self.apply(signals).await
    }

    /// Whether a server of the app answers, and what is known if not.
    /// `None` while a job for the app may be replacing it.
    async fn ask(
        &self,
        slug: &str,
        op: fn(AppRef) -> Operation,
    ) -> Result<Option<(bool, String)>, MonitorError> {
        let Ok(app) = AppName::parse(slug) else {
            return Ok(None);
        };
        if self.store.has_open_job(slug)? {
            return Ok(None);
        }
        let op = op(AppRef { app });
        let name = op.name();
        let OkDetail::DatabaseStatus {
            state,
            ready,
            oom_killed,
            lines,
        } = self.helper.call(op).await?
        else {
            return Err(MonitorError::UnexpectedAnswer(name));
        };
        // Asked while a job began: a failure says nothing.
        if !ready && self.store.has_open_job(slug)? {
            return Ok(None);
        }
        let detail = if oom_killed {
            "it ran out of memory".to_owned()
        } else {
            let last = lines.last().map_or("", |l| l.text.as_str());
            format!("container {}: {last}", state_name(state))
        };
        Ok(Some((ready, detail)))
    }

    /// Stores the usage of every app volume and checks it against the
    /// volume alert. A helper without a volume directory is not an error.
    pub async fn volumes_tick(&mut self) -> Result<(), MonitorError> {
        let volumes = match self.helper.call(Operation::VolumeList).await {
            Ok(OkDetail::Volumes { volumes, truncated }) => {
                if truncated {
                    tracing::warn!("more volumes than one volume.list answer holds");
                }
                volumes
            }
            Ok(_) => return Err(MonitorError::UnexpectedAnswer("volume.list")),
            Err(HelperError::Refused {
                code: ErrorCode::Conflict,
                ..
            }) => return Ok(()),
            Err(e) => return Err(e.into()),
        };
        let usage: Vec<VolumeUsage> = volumes
            .into_iter()
            .map(|v| VolumeUsage {
                app: v.app.as_str().to_owned(),
                database: v.kind == VolumeKind::Database,
                size_bytes: v.size_bytes,
                mounted: v.mounted,
                used_bytes: v.used_bytes,
            })
            .collect();
        self.metrics.insert_volumes((self.clock)(), &usage)?;
        let signals = self.eval.volumes(&usage);
        self.apply(signals).await
    }

    pub fn prune(&self) -> Result<usize, MonitorError> {
        let keep = i64::try_from(self.config.retention.as_secs()).unwrap_or(i64::MAX);
        Ok(self.metrics.prune((self.clock)().saturating_sub(keep))?)
    }

    /// Runs until `stop` resolves. Errors are logged and the loop goes on.
    pub async fn run(mut self, stop: impl Future<Output = ()>) {
        use tokio::time::{MissedTickBehavior, interval};
        let mut host = interval(self.config.host_every);
        let mut containers = interval(self.config.containers_every);
        let mut probes = interval(self.config.probes_every);
        let mut databases = interval(self.config.probes_every);
        let mut volumes = interval(self.config.volumes_every);
        let mut prune = interval(self.config.prune_every);
        for t in [
            &mut host,
            &mut containers,
            &mut probes,
            &mut databases,
            &mut volumes,
            &mut prune,
        ] {
            t.set_missed_tick_behavior(MissedTickBehavior::Delay);
        }
        let volumes_changed = self.config.volumes_changed.clone();
        tokio::pin!(stop);
        loop {
            let (what, result) = tokio::select! {
                () = &mut stop => return,
                _ = host.tick() => ("host", self.host_tick().await),
                _ = containers.tick() => ("containers", self.containers_tick().await),
                _ = probes.tick() => ("probes", self.probes_tick().await),
                _ = databases.tick() => ("databases", self.databases_tick().await),
                _ = volumes.tick() => ("volumes", self.volumes_tick().await),
                () = volumes_changed.notified() => ("volumes", self.volumes_tick().await),
                _ = prune.tick() => ("prune", self.prune().map(|_| ())),
            };
            if let Err(e) = result {
                tracing::warn!(tick = what, error = %e, "monitor tick failed");
            }
        }
    }
}

#[cfg(test)]
#[path = "monitor/tests.rs"]
mod tests;
