//! The job runner: deploy, remove and re-route apps.

use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use kh_core::source::GitUrl;
use kh_core::{AppSlug, JobKind, Source, Template};
use kh_jobs::{Clock, Failure, Runner};
use kh_protocol::{
    AppDeployment, AppName, AppRef, ApplyRoute, BuildImage, BuildLimits, ContextPath, EnsureVolume,
    EnvName, EnvValue, EnvVar, ErrorCode, ImageRef, IpNet, Limits, MountPath, OkDetail, Operation,
    PullImage, RunApp, Upstream, VolumeKind, WebProtection,
};
use kh_secrets::MasterKey;
use kh_store::apps::{AppRow, Placement, state};
use kh_store::jobs::JobRow;
use kh_store::{Store, StoreError};

use crate::backup::Backups;
use crate::images::image_of;
use crate::source::access::{self, AccessError};
use crate::source::{ContextKind, FetchError, FetchRequest, Fetcher, Packaged};
use crate::{Dns, Helper, HelperError, Probe, app_name, hostnames, template};

mod database;
mod disk;
mod lifecycle;
mod public_api;
mod restore;
mod rollback;

pub use public_api::settle_public_api;
pub(crate) use rollback::recorded_image;

/// Setting keys the workflow reads.
pub mod settings {
    pub const PUBLIC_IPV4: &str = "server.public_ipv4";
    pub const PUBLIC_IPV6: &str = "server.public_ipv6";
    /// The name under which the internet reaches webhooks and deploys with a
    /// token (ADR-0035). Not set while that is closed.
    pub const PUBLIC_API_HOST: &str = "public_api.host";
}

/// Scope under which an app's environment variables are sealed.
pub fn env_scope(slug: &str) -> String {
    format!("app:{slug}")
}

#[derive(Debug, Clone)]
pub struct DeployerConfig {
    /// Loopback ports for app containers; must match the helper's range.
    pub port_range: RangeInclusive<u16>,
    /// How long a new container has to answer its health probe.
    pub health_deadline: Duration,
    /// How long a database has to answer after it was started.
    pub database_deadline: Duration,
    /// Where build contexts are written; must match the helper's
    /// `--build-dir`.
    pub build_dir: PathBuf,
    /// Limits for the build containers (`RUN` steps).
    pub build_limits: BuildLimits,
}

impl Default for DeployerConfig {
    fn default() -> Self {
        Self {
            port_range: 20000..=29999,
            health_deadline: Duration::from_secs(60),
            database_deadline: Duration::from_secs(120),
            build_dir: PathBuf::from("/var/lib/keelhost/builds"),
            build_limits: BuildLimits {
                memory_mib: 1024,
                cpu_millis: 1000,
            },
        }
    }
}

pub struct Deployer<H, D, P, F> {
    pub store: Arc<Store>,
    pub key: Arc<MasterKey>,
    pub helper: Arc<H>,
    pub dns: D,
    pub probe: P,
    pub fetcher: F,
    pub config: DeployerConfig,
    pub clock: Clock,
    /// Where a volume's files come back from.
    pub backups: Option<Arc<Backups>>,
    /// Tells the monitor to look at the volumes now, not in a minute.
    pub volumes_changed: Arc<tokio::sync::Notify>,
}

impl<H, D, P, F> std::fmt::Debug for Deployer<H, D, P, F> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Deployer")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

fn store_fail(e: StoreError) -> Failure {
    Failure::transient(format!("state store: {e}"))
}

fn helper_fail(e: HelperError) -> Failure {
    if e.is_transient() {
        Failure::transient(e.to_string())
    } else {
        Failure::permanent(e.to_string())
    }
}

fn unexpected(op: &str, detail: &OkDetail) -> Failure {
    Failure::permanent(format!("unexpected helper answer to {op}: {detail:?}"))
}

/// `source:` is about reaching the repository, `repository:` about what is
/// in it. The assistant tells them apart by that word.
fn fetch_fail(e: FetchError) -> Failure {
    match e {
        FetchError::Source(why) => Failure::permanent(format!("repository: {why}")),
        e if e.is_transient() => Failure::transient(format!("source: {e}")),
        e => Failure::permanent(format!("source: {e}")),
    }
}

fn access_fail(e: AccessError) -> Failure {
    match e {
        AccessError::Store(e) => store_fail(e),
        e => Failure::permanent(format!("source: {e}")),
    }
}

/// An app's environment with the addresses of its database and Redis,
/// opened for one helper request.
pub(crate) fn app_env(store: &Store, key: &MasterKey, slug: &str) -> Result<Vec<EnvVar>, Failure> {
    let scope = env_scope(slug);
    let sealed = store.secrets(&scope).map_err(store_fail)?;
    let mut env = sealed
        .into_iter()
        .map(|(name, bytes)| {
            let plain = key
                .open(&scope, &name, &bytes)
                .map_err(|e| Failure::permanent(format!("env {name}: {e}")))?;
            let text = std::str::from_utf8(&plain)
                .map_err(|_| Failure::permanent(format!("env {name} is not UTF-8")))?;
            Ok(EnvVar {
                name: EnvName::parse(&name).map_err(Failure::permanent)?,
                value: EnvValue::parse(text).map_err(Failure::permanent)?,
            })
        })
        .collect::<Result<Vec<_>, Failure>>()?;
    crate::database::add_connection(&mut env, store, key, slug)?;
    Ok(env)
}

/// Where the image of a deploy comes from.
enum Plan {
    Pull(ImageRef),
    Build {
        url: GitUrl,
        branch: String,
        kind: ContextKind,
    },
    Template(Template),
}

/// An image to run, and the port of its app if that was found out.
struct Ready {
    image: ImageRef,
    port: Option<u16>,
}

/// The top of a build log: what is worth knowing before the build's output.
fn first_lines(context: &Packaged) -> Vec<String> {
    let mut log: Vec<String> = context.notes.iter().map(|n| format!("note: {n}")).collect();
    if context.packed.skipped_links > 0 {
        log.push(format!(
            "note: {} symbolic links in the repository were left out of the build",
            context.packed.skipped_links
        ));
    }
    log
}

/// Sets `PORT` to where the panel will look for the app, whatever the owner
/// put there: with another value the app could not be reached.
fn tell_port(env: &mut Vec<EnvVar>, port: u16) -> Result<(), Failure> {
    env.retain(|e| e.name.as_str() != "PORT");
    env.push(EnvVar {
        name: EnvName::parse("PORT").map_err(Failure::permanent)?,
        value: EnvValue::parse(&port.to_string()).map_err(Failure::permanent)?,
    });
    Ok(())
}

/// The pieces of a stored app that a deploy needs, validated once.
struct Target {
    row: AppRow,
    name: AppName,
    plan: Plan,
}

impl Target {
    fn finds_out_port(&self) -> bool {
        let Plan::Build { kind, .. } = &self.plan else {
            return false;
        };
        matches!(kind, ContextKind::Detect(_))
    }
}

impl<H: Helper, D: crate::Dns, P: Probe, F: Fetcher> Deployer<H, D, P, F> {
    fn now(&self) -> i64 {
        (self.clock)()
    }

    fn target(&self, slug: &AppSlug) -> Result<Target, Failure> {
        let row = self
            .store
            .app(slug.as_str())
            .map_err(store_fail)?
            .ok_or_else(|| Failure::permanent("the app no longer exists"))?;
        let source: Source = serde_json::from_str(&row.source_json)
            .map_err(|e| Failure::permanent(format!("stored source is invalid: {e}")))?;
        source
            .validate()
            .map_err(|e| Failure::permanent(format!("stored source is invalid: {e}")))?;
        let git = |url: &str| GitUrl::parse(url).map_err(|e| Failure::permanent(e.to_string()));
        let plan = match source {
            Source::OciImage { reference } => {
                Plan::Pull(ImageRef::parse(&reference).map_err(Failure::permanent)?)
            }
            Source::GitDockerfile {
                url,
                branch,
                dockerfile,
            } => Plan::Build {
                url: git(&url)?,
                branch,
                kind: ContextKind::Dockerfile(dockerfile),
            },
            Source::StaticSite { url, branch } => Plan::Build {
                url: git(&url)?,
                branch,
                kind: ContextKind::StaticSite,
            },
            Source::GitAuto { url, branch, hints } => Plan::Build {
                url: git(&url)?,
                branch,
                kind: ContextKind::Detect(hints),
            },
            Source::Template { template } => Plan::Template(template),
        };
        let name = app_name(slug).map_err(|e| Failure::permanent(e.to_string()))?;
        Ok(Target { row, name, plan })
    }

    async fn ensure_dns(&self, domains: &[String]) -> Result<(), Failure> {
        let ip = |key| self.store.setting(key).ok().flatten();
        let v4 = ip(settings::PUBLIC_IPV4).and_then(|s| s.parse().ok());
        let v6 = ip(settings::PUBLIC_IPV6).and_then(|s| s.parse().ok());
        if v4.is_none() && v6.is_none() {
            tracing::info!("no public address configured; leaving DNS alone");
            return Ok(());
        }
        match self.dns.ensure(domains, v4, v6).await {
            Ok(managed) => {
                tracing::info!(managed, "DNS checked");
                Ok(())
            }
            Err(e) if e.is_transient() => Err(Failure::transient(format!("DNS: {e}"))),
            Err(e) => Err(Failure::permanent(format!("DNS: {e}"))),
        }
    }

    async fn deploy(&self, slug: &AppSlug) -> Result<(), Failure> {
        let t = self.target(slug)?;
        let hosts = hostnames(&t.row.domains).map_err(|e| Failure::permanent(e.to_string()))?;
        self.check_template(&t)?;
        self.ensure_dns(&t.row.domains).await?;
        let id = self
            .store
            .create_deployment(slug.as_str(), self.now())
            .map_err(store_fail)?;
        let started = match self.prepare_image(&t, id).await {
            Ok(Ready { image, port }) => match self.settle_port(&t, port) {
                Ok(port) => self.start_and_route(&t, id, image, port, hosts).await,
                Err(f) => Err(f),
            },
            Err(f) => Err(f),
        };
        self.settle(&t, id, started).await
    }

    /// The port the app is expected on. One that was found out is written
    /// down with the app, where its owner and the monitor look for it.
    fn settle_port(&self, t: &Target, found: Option<u16>) -> Result<u16, Failure> {
        let port = found.unwrap_or(t.row.internal_port);
        if port != t.row.internal_port {
            self.store
                .set_internal_port(&t.row.slug, port)
                .map_err(store_fail)?;
        }
        Ok(port)
    }

    /// A template cannot run without its database. The job that makes it
    /// may still be waiting for another try, so this is tried again too.
    fn check_template(&self, t: &Target) -> Result<(), Failure> {
        let Plan::Template(template) = &t.plan else {
            return Ok(());
        };
        let database = self.store.database(&t.row.slug).map_err(store_fail)?;
        if database.is_some_and(|d| d.started_at.is_some()) {
            return Ok(());
        }
        Err(Failure::transient(format!(
            "{} needs the app's database, which is not running; see the Database tab",
            template.title()
        )))
    }

    /// How long the new container may take to answer. A template's first
    /// start also copies the app into its volume and sets it up.
    fn health_deadline(&self, t: &Target) -> Duration {
        match t.plan {
            Plan::Template(_) => self.config.health_deadline * 3,
            _ => self.config.health_deadline,
        }
    }

    /// Makes a started deployment the live one, or cleans up after one
    /// that did not start. The old version keeps serving until here.
    async fn settle(
        &self,
        t: &Target,
        id: i64,
        started: Result<(), Failure>,
    ) -> Result<(), Failure> {
        match started {
            Ok(()) => {
                if let Plan::Template(template) = t.plan {
                    template::forget_setup(&self.store, template, &t.row.slug);
                }
                self.retire_previous(t, id).await?;
                self.clean_up(&[]).await;
                Ok(())
            }
            Err(f) => {
                self.remove_container(&t.name, id).await;
                let _ = self.store.fail_deployment(id, &f.message, self.now());
                Err(f)
            }
        }
    }

    /// Creates the app's volume on first use and waits until it is
    /// mounted (ADR-0012). Returns where the container mounts it.
    async fn ensure_volume(&self, t: &Target) -> Result<Option<MountPath>, Failure> {
        let Some(v) = &t.row.volume else {
            return Ok(None);
        };
        let path = MountPath::parse(&v.path)
            .map_err(|e| Failure::permanent(format!("volume path: {e}")))?;
        let op = Operation::VolumeEnsure(EnsureVolume {
            app: t.name.clone(),
            kind: VolumeKind::App,
            size_mib: v.size_mib,
        });
        match self.helper.call(op).await.map_err(helper_fail)? {
            OkDetail::VolumeReady { size_bytes, .. } => {
                self.record_volume_size(&t.row, size_bytes)?;
                Ok(Some(path))
            }
            other => Err(unexpected("volume.ensure", &other)),
        }
    }

    async fn ensure_network(&self, app: &AppName) -> Result<(), Failure> {
        let app = AppRef { app: app.clone() };
        self.helper
            .call(Operation::DockerEnsureNetwork(app))
            .await
            .map_err(helper_fail)
            .map(|_| ())
    }

    /// Pulls or builds the app's image and returns it with its digest.
    async fn prepare_image(&self, t: &Target, id: i64) -> Result<Ready, Failure> {
        // The network comes first: build steps run on it too.
        self.ensure_network(&t.name).await?;
        match &t.plan {
            Plan::Pull(image) => {
                let pull = Operation::DockerPullImage(PullImage {
                    image: image.clone(),
                });
                match self.helper.call(pull).await.map_err(helper_fail)? {
                    OkDetail::ImagePulled { digest } => Ok(Ready {
                        image: image.pinned_to(&digest),
                        port: None,
                    }),
                    other => Err(unexpected("pull", &other)),
                }
            }
            Plan::Build { url, branch, kind } => {
                let dest = self.context_path(t, id);
                let context = self.fetch(t, id, url, branch, kind.clone(), &dest).await?;
                let port = context.port;
                let image = self.build(t, id, context, &dest).await?;
                Ok(Ready { image, port })
            }
            Plan::Template(template) => {
                let dest = self.context_path(t, id);
                let packed = template::package(*template, &dest)
                    .map_err(|e| Failure::transient(format!("build context: {e}")))?;
                self.store.start_build(id, None).map_err(store_fail)?;
                let context = Packaged {
                    dockerfile: template::DOCKERFILE.to_owned(),
                    packed,
                    ..Packaged::default()
                };
                let image = self.build(t, id, context, &dest).await?;
                Ok(Ready { image, port: None })
            }
        }
    }

    /// Runs `image` next to the live version and moves the route to it
    /// once it answers. Limits, env and volume are the app's current ones.
    async fn start_and_route(
        &self,
        t: &Target,
        id: i64,
        image: ImageRef,
        container_port: u16,
        hosts: Vec<kh_protocol::Hostname>,
    ) -> Result<(), Failure> {
        let digest = image
            .digest()
            .ok_or_else(|| Failure::permanent("the image has no digest"))?;
        let volume = self.ensure_volume(t).await?;
        let placement = Placement {
            image: image.as_str(),
            digest: digest.as_str(),
            container_port,
        };
        let port = self
            .store
            .assign_port(id, &placement, &self.config.port_range)
            .map_err(store_fail)?;
        let limits = Limits {
            memory_mib: t.row.limits.memory_mib,
            cpu_millis: t.row.limits.cpu_millis,
            pids: t.row.limits.pids,
        };
        let mut env = app_env(&self.store, &self.key, &t.row.slug)?;
        if t.finds_out_port() {
            tell_port(&mut env, container_port)?;
        }
        let run = RunApp {
            app: t.name.clone(),
            deployment: u64::try_from(id).map_err(|_| Failure::permanent("bad deployment id"))?,
            image,
            container_port,
            host_port: port,
            limits,
            env,
            volume,
        };
        self.helper
            .call(Operation::DockerRunApp(run))
            .await
            .map_err(helper_fail)?;
        self.probe
            .wait_healthy(port, self.health_deadline(t))
            .await
            .map_err(|e| Failure::permanent(format!("the app did not answer on its port: {e}")))?;
        let route = ApplyRoute {
            app: t.name.clone(),
            hosts,
            upstream: Upstream::Loopback { port },
            protection: self.web_protection(&t.row.slug)?,
        };
        self.helper
            .call(Operation::CaddyApplyRoute(route))
            .await
            .map_err(helper_fail)?;
        Ok(())
    }

    fn context_path(&self, t: &Target, id: i64) -> PathBuf {
        let app = self.config.build_dir.join(t.name.as_str());
        app.join(format!("{id}.tar"))
    }

    /// Clones the source and packs it into `dest`.
    async fn fetch(
        &self,
        t: &Target,
        id: i64,
        url: &GitUrl,
        branch: &str,
        kind: ContextKind,
        dest: &Path,
    ) -> Result<Packaged, Failure> {
        let access = access::load(&self.store, &self.key, &t.row.slug, url).map_err(access_fail)?;
        let fetched = self
            .fetcher
            .fetch(FetchRequest {
                url: url.clone(),
                branch: branch.to_owned(),
                access,
                kind,
                dest: dest.to_owned(),
            })
            .await
            .map_err(fetch_fail)?;
        tracing::info!(
            app = t.name.as_str(),
            commit = %fetched.commit,
            files = fetched.context.packed.files,
            bytes = fetched.context.packed.bytes,
            "source packed"
        );
        self.store
            .start_build(id, Some(&fetched.commit))
            .map_err(store_fail)?;
        Ok(fetched.context)
    }

    /// Has the helper build the context at `dest` and returns the image.
    /// The file is removed whatever happens.
    async fn build(
        &self,
        t: &Target,
        id: i64,
        context: Packaged,
        dest: &Path,
    ) -> Result<ImageRef, Failure> {
        let build = u64::try_from(id).map_err(|_| Failure::permanent("bad deployment id"))?;
        let dockerfile = ContextPath::parse(&context.dockerfile).map_err(Failure::permanent);
        let result = match dockerfile {
            Ok(dockerfile) => {
                let op = Operation::DockerBuildImage(BuildImage {
                    app: t.name.clone(),
                    build,
                    dockerfile,
                    limits: self.config.build_limits,
                });
                Ok(self.helper.call(op).await)
            }
            Err(f) => Err(f),
        };
        if let Err(e) = std::fs::remove_file(dest) {
            tracing::warn!(path = %dest.display(), error = %e, "could not remove build context");
        }
        let mut log = first_lines(&context);
        match result? {
            Ok(OkDetail::ImageBuilt { image, log: out }) => {
                log.extend(out);
                self.store
                    .set_build_log(id, &log.join("\n"))
                    .map_err(store_fail)?;
                Ok(image)
            }
            Ok(other) => Err(unexpected("build", &other)),
            Err(HelperError::Refused {
                code: ErrorCode::Upstream,
                message,
                ..
            }) if message.contains(OkDetail::BUILD_LOG_MARKER) => {
                // The build ran and failed: a problem in the source, so a
                // retry would fail the same way.
                let (reason, out) = message
                    .split_once(OkDetail::BUILD_LOG_MARKER)
                    .unwrap_or((&message, ""));
                if !out.is_empty() {
                    log.push(out.to_owned());
                }
                let _ = self.store.set_build_log(id, &log.join("\n"));
                let mut reason = reason.to_owned();
                if reason.contains("non-zero code: 137") {
                    reason.push_str(&format!(
                        "; it was stopped, most likely because it needed more than the {} MiB of \
                         memory that a build gets",
                        self.config.build_limits.memory_mib
                    ));
                }
                Err(Failure::permanent(reason))
            }
            Err(e) => Err(helper_fail(e)),
        }
    }

    async fn retire_previous(&self, t: &Target, id: i64) -> Result<(), Failure> {
        let old = self
            .store
            .promote_deployment(&t.row.slug, id, self.now())
            .map_err(store_fail)?;
        for d in old {
            self.remove_container(&t.name, d.id).await;
        }
        Ok(())
    }

    /// Best effort: a leftover container is reported, not fatal.
    async fn remove_container(&self, app: &AppName, id: i64) {
        let Ok(deployment) = u64::try_from(id) else {
            return;
        };
        let op = Operation::DockerRemoveAppContainer(AppDeployment {
            app: app.clone(),
            deployment,
        });
        if let Err(e) = self.helper.call(op).await {
            tracing::warn!(deployment = id, error = %e, "could not remove container");
        }
    }

    async fn remove_app(&self, slug: &AppSlug) -> Result<(), Failure> {
        let name = app_name(slug).map_err(|e| Failure::permanent(e.to_string()))?;
        self.helper
            .call(Operation::CaddyRemoveRoute(AppRef { app: name.clone() }))
            .await
            .map_err(helper_fail)?;
        let deployments = self
            .store
            .deployments(slug.as_str(), u32::MAX)
            .map_err(store_fail)?;
        for d in deployments
            .iter()
            .filter(|d| d.state == state::LIVE || d.state == state::STARTING)
        {
            let op = Operation::DockerRemoveAppContainer(AppDeployment {
                app: name.clone(),
                deployment: u64::try_from(d.id).unwrap_or_default(),
            });
            self.helper.call(op).await.map_err(helper_fail)?;
        }
        if self
            .store
            .database(slug.as_str())
            .map_err(store_fail)?
            .is_some()
        {
            self.remove_database(slug).await?;
        }
        if self
            .store
            .cache(slug.as_str())
            .map_err(store_fail)?
            .is_some()
        {
            self.remove_cache(slug).await?;
        }
        self.store.delete_app(slug.as_str()).map_err(store_fail)?;
        let images: Vec<_> = deployments
            .iter()
            .filter(|d| !d.image_cleaned)
            .filter_map(|d| Some(image_of(d)?.0))
            .collect();
        self.clean_up(&images).await;
        Ok(())
    }

    fn web_protection(&self, slug: &str) -> Result<WebProtection, Failure> {
        let row = self.store.web_protection(slug).map_err(store_fail)?;
        let nets = row.allow_from.iter().map(|n| IpNet::parse(n));
        Ok(WebProtection {
            enabled: row.enabled,
            allow_from: nets
                .collect::<Result<_, _>>()
                .map_err(|e| Failure::permanent(format!("stored address: {e}")))?,
        })
    }

    async fn reroute(&self, slug: &AppSlug) -> Result<(), Failure> {
        let t = self.target(slug)?;
        let live = self
            .store
            .live_deployment(slug.as_str())
            .map_err(store_fail)?;
        let Some(live) = live else {
            tracing::info!(
                app = slug.as_str(),
                "nothing is live; the next deploy sets the route"
            );
            return Ok(());
        };
        let port = live
            .host_port
            .ok_or_else(|| Failure::permanent("live deployment has no port"))?;
        let hosts = hostnames(&t.row.domains).map_err(|e| Failure::permanent(e.to_string()))?;
        self.ensure_dns(&t.row.domains).await?;
        let route = ApplyRoute {
            app: t.name.clone(),
            hosts,
            upstream: Upstream::Loopback { port },
            protection: self.web_protection(&t.row.slug)?,
        };
        self.helper
            .call(Operation::CaddyApplyRoute(route))
            .await
            .map_err(helper_fail)
            .map(|_| ())
    }
}

impl<H: Helper, D: Dns, P: Probe, F: Fetcher> Runner for Deployer<H, D, P, F> {
    async fn run(&self, job: &JobRow) -> Result<(), Failure> {
        let kind: JobKind = serde_json::from_str(&job.kind_json)
            .map_err(|e| Failure::permanent(format!("unknown job: {e}")))?;
        match &kind {
            JobKind::Deploy { app } => self.deploy(app).await,
            JobKind::RemoveApp { app } => self.remove_app(app).await,
            JobKind::ApplyRoute { app } => self.reroute(app).await,
            JobKind::Rollback { app, to } => self.roll_back(app, *to).await,
            JobKind::Stop { app } => self.stop(app).await,
            JobKind::Start { app } => self.start(app).await,
            JobKind::Restart { app } => self.restart(app).await,
            JobKind::ApplyDatabase { app } => self.apply_database(app).await,
            JobKind::DumpDatabase { app } => self.dump_database(app).await,
            JobKind::RemoveDatabase { app } => self.remove_database(app).await,
            JobKind::ApplyCache { app } => self.apply_cache(app).await,
            JobKind::RemoveCache { app } => self.remove_cache(app).await,
            JobKind::RestoreVolume {
                app,
                snapshot,
                delete_first,
                start_after,
            } => {
                let how = restore::How {
                    delete_first: *delete_first,
                    start_after: *start_after,
                };
                self.restore_volume(app, snapshot, how).await
            }
            JobKind::GrowVolume {
                app,
                database,
                size_mib,
            } => self.grow_volume(app, *database, *size_mib).await,
            JobKind::DestroyVolume { app, database } => self.destroy_volume(app, *database).await,
            JobKind::CleanImages => self.clean_images().await,
            JobKind::ApplyPublicApi => self.apply_public_api().await,
            JobKind::Backup { .. } => Err(Failure::permanent(
                "this job kind is not supported in this version",
            )),
        }
    }

    /// The files come from a bucket far away and can be many.
    fn is_long(&self, job: &JobRow) -> bool {
        matches!(
            serde_json::from_str(&job.kind_json),
            Ok(JobKind::RestoreVolume { .. })
        )
    }
}

#[cfg(test)]
mod tests;
