//! Shared state handed to every handler.

use std::path::PathBuf;
use std::sync::Arc;

use kh_deploy::auto_deploy::Pushes;
use kh_deploy::backup::Backups;
use kh_deploy::source::access::RepoCheck;
use kh_deploy::{FileAccess, FirewallAccess, ImageCount, LogReader, TaskStarter, WebhookNotifier};
use kh_secrets::MasterKey;
use kh_store::{MetricsDb, Store};
use tokio::sync::Notify;

use crate::access::RateLimit;
use crate::challenges::Challenges;
use crate::files::Files;
use crate::uploads::Uploads;

/// Seconds since the Unix epoch. Injected so tests can move time.
pub type Clock = Arc<dyn Fn() -> i64 + Send + Sync>;

#[derive(Debug, Clone)]
pub struct ApiConfig {
    /// Built web UI (`apps/web/build`). `None` serves the API only.
    pub web_dir: Option<PathBuf>,
    /// Cloudflare API base; a mock server in tests.
    pub cloudflare_api: String,
    /// Whether the second listener runs (ADR-0035). Without it the public
    /// address stays closed.
    pub public_api: bool,
    /// For tests only: the AI provider may be a mock server on this
    /// machine, and app domains are not looked up in DNS.
    pub offline: bool,
}

impl Default for ApiConfig {
    fn default() -> Self {
        Self {
            web_dir: None,
            cloudflare_api: kh_cloudflare::API_BASE.to_owned(),
            public_api: true,
            offline: false,
        }
    }
}

/// What [`AppState`] dereferences to. Fields stay crate-private.
pub struct Inner {
    pub(crate) store: Arc<Store>,
    /// Samples written by the monitor (`metrics.db`).
    pub(crate) metrics: Arc<MetricsDb>,
    pub(crate) key: Arc<MasterKey>,
    pub(crate) clock: Clock,
    /// Wakes the job worker when a job is queued.
    pub(crate) jobs: Arc<Notify>,
    pub(crate) config: ApiConfig,
    /// Requests of each API token in the current minute.
    pub(crate) rate: RateLimit,
    /// Passkey requests waiting for the browser's answer.
    pub(crate) challenges: Challenges,
    /// Off-site backups; `None` when the panel runs without them.
    pub(crate) backups: Option<Arc<Backups>>,
    /// Reads runtime logs through the helper; `None` when there is none.
    pub(crate) logs: Option<Arc<dyn LogReader>>,
    /// Counts images through the helper; `None` when there is none.
    pub(crate) images: Option<Arc<dyn ImageCount>>,
    /// Reads and changes files in volumes; `None` when there is no helper.
    pub(crate) files: Option<Files>,
    /// Runs scheduled tasks by hand; `None` when there is no scheduler.
    pub(crate) tasks: Option<Arc<dyn TaskStarter>>,
    /// Tries tokens of private repositories; `None` without Git.
    pub(crate) repos: Option<Arc<dyn RepoCheck>>,
    /// The host firewall; `None` when there is no helper.
    pub(crate) firewall: Option<Arc<dyn FirewallAccess>>,
    /// Wakes the plan runner when a plan is approved.
    pub(crate) plan_approved: Arc<Notify>,
    /// Pushes that Git hosts reported, for the automatic deploys.
    pub(crate) pushes: Arc<Pushes>,
}

#[derive(Clone)]
pub struct AppState(Arc<Inner>);

impl std::fmt::Debug for Inner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Inner")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

impl std::fmt::Debug for AppState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AppState").finish_non_exhaustive()
    }
}

impl std::ops::Deref for AppState {
    type Target = Inner;
    fn deref(&self) -> &Inner {
        &self.0
    }
}

impl AppState {
    pub fn new(
        store: Arc<Store>,
        metrics: Arc<MetricsDb>,
        key: Arc<MasterKey>,
        clock: Clock,
        jobs: Arc<Notify>,
        config: ApiConfig,
    ) -> Self {
        Self(Arc::new(Inner {
            store,
            metrics,
            key,
            clock,
            jobs,
            config,
            rate: RateLimit::default(),
            challenges: Challenges::default(),
            backups: None,
            logs: None,
            images: None,
            files: None,
            tasks: None,
            repos: None,
            firewall: None,
            plan_approved: Arc::new(Notify::new()),
            pushes: Arc::new(Pushes::default()),
        }))
    }

    /// Adds the backup service. Call right after [`AppState::new`].
    #[must_use]
    pub fn with_backups(self, backups: Arc<Backups>) -> Self {
        match Arc::try_unwrap(self.0) {
            Ok(mut inner) => {
                inner.backups = Some(backups);
                Self(Arc::new(inner))
            }
            Err(shared) => {
                tracing::error!("backups were added after the state was shared; they stay off");
                Self(shared)
            }
        }
    }

    /// Adds the runtime log reader. Call right after [`AppState::new`].
    #[must_use]
    pub fn with_logs(self, logs: Arc<dyn LogReader>) -> Self {
        match Arc::try_unwrap(self.0) {
            Ok(mut inner) => {
                inner.logs = Some(logs);
                Self(Arc::new(inner))
            }
            Err(shared) => {
                tracing::error!("logs were added after the state was shared; they stay off");
                Self(shared)
            }
        }
    }

    /// Adds what counts images. Call right after [`AppState::new`].
    #[must_use]
    pub fn with_images(self, images: Arc<dyn ImageCount>) -> Self {
        match Arc::try_unwrap(self.0) {
            Ok(mut inner) => {
                inner.images = Some(images);
                Self(Arc::new(inner))
            }
            Err(shared) => {
                tracing::error!("images were added after the state was shared; they stay off");
                Self(shared)
            }
        }
    }

    /// Adds the task scheduler. Call right after [`AppState::new`].
    #[must_use]
    pub fn with_tasks(self, tasks: Arc<dyn TaskStarter>) -> Self {
        match Arc::try_unwrap(self.0) {
            Ok(mut inner) => {
                inner.tasks = Some(tasks);
                Self(Arc::new(inner))
            }
            Err(shared) => {
                tracing::error!("tasks were added after the state was shared; they stay off");
                Self(shared)
            }
        }
    }

    /// Adds the check of repository tokens. Call right after
    /// [`AppState::new`].
    #[must_use]
    pub fn with_repos(self, repos: Arc<dyn RepoCheck>) -> Self {
        match Arc::try_unwrap(self.0) {
            Ok(mut inner) => {
                inner.repos = Some(repos);
                Self(Arc::new(inner))
            }
            Err(shared) => {
                tracing::error!("repos were added after the state was shared; they stay off");
                Self(shared)
            }
        }
    }

    /// Shares the signal that wakes the plan runner. Call right after
    /// [`AppState::new`].
    #[must_use]
    pub fn with_plan_signal(self, approved: Arc<Notify>) -> Self {
        match Arc::try_unwrap(self.0) {
            Ok(mut inner) => {
                inner.plan_approved = approved;
                Self(Arc::new(inner))
            }
            Err(shared) => {
                tracing::error!(
                    "the plan signal was added after the state was shared; plans start late"
                );
                Self(shared)
            }
        }
    }

    /// Shares the pushes that the automatic deploys look at. Call right
    /// after [`AppState::new`].
    #[must_use]
    pub fn with_pushes(self, pushes: Arc<Pushes>) -> Self {
        match Arc::try_unwrap(self.0) {
            Ok(mut inner) => {
                inner.pushes = pushes;
                Self(Arc::new(inner))
            }
            Err(shared) => {
                tracing::error!(
                    "pushes were added after the state was shared; webhooks do nothing"
                );
                Self(shared)
            }
        }
    }

    /// Adds the host firewall. Call right after [`AppState::new`].
    #[must_use]
    pub fn with_firewall(self, firewall: Arc<dyn FirewallAccess>) -> Self {
        match Arc::try_unwrap(self.0) {
            Ok(mut inner) => {
                inner.firewall = Some(firewall);
                Self(Arc::new(inner))
            }
            Err(shared) => {
                tracing::error!("the firewall was added after the state was shared; it stays off");
                Self(shared)
            }
        }
    }

    /// Adds the file manager. `upload_dir` must be the helper's
    /// `--upload-dir`; it is created, and emptied of old uploads. Call right
    /// after [`AppState::new`].
    pub fn with_files(
        self,
        access: Arc<dyn FileAccess>,
        upload_dir: PathBuf,
    ) -> std::io::Result<Self> {
        let uploads = Uploads::open(upload_dir)?;
        match Arc::try_unwrap(self.0) {
            Ok(mut inner) => {
                inner.files = Some(Files { access, uploads });
                Ok(Self(Arc::new(inner)))
            }
            Err(shared) => {
                tracing::error!("files were added after the state was shared; they stay off");
                Ok(Self(shared))
            }
        }
    }

    pub(crate) fn now(&self) -> i64 {
        (self.clock)()
    }

    /// Appends to the audit log. A failed audit write fails the request:
    /// an action that cannot be recorded should not happen silently.
    pub(crate) fn audit(
        &self,
        actor: &str,
        action: &str,
        target: &str,
        detail: &str,
    ) -> crate::ApiResult<()> {
        self.store.audit(actor, action, target, detail)?;
        Ok(())
    }

    /// Tells the owner about a change to how the account is protected,
    /// through the alert webhook if one is set. Runs in the background: a
    /// slow or broken webhook never holds up or undoes the change.
    pub(crate) fn tell_owner(&self, message: String) {
        let notifier = WebhookNotifier {
            store: self.store.clone(),
            key: self.key.clone(),
        };
        let at = self.now();
        tokio::spawn(async move { notifier.notice(&message, at).await });
    }
}
