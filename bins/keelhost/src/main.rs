//! `keelhost`: the non-root control plane.
//!
//! Listens on loopback only. The panel is reached through an SSH tunnel,
//! Cloudflare Access or WireGuard; it is never public by default. A second
//! listener on 127.0.0.1:8471 answers webhooks and deploys with an API
//! token, once the owner opens a public address for them (ADR-0035).
//!
//! `keelhost openapi` prints the OpenAPI document and exits.
//!
//! Configuration comes from the environment (the systemd unit sets it):
//!
//! | Variable | Default |
//! |---|---|
//! | `KEELHOST_LISTEN` | `127.0.0.1:8470` |
//! | `KEELHOST_STATE_DIR` | `/var/lib/keelhost` |
//! | `KEELHOST_WEB_DIR` | `/usr/share/keelhost/web` (skipped if missing) |
//! | `KEELHOST_HELPER_SOCKET` | `/run/keelhost/helper.sock` |
//! | `KEELHOST_MASTER_KEY_FILE` | `$CREDENTIALS_DIRECTORY/keelhost-master-key` |
//! | `KEELHOST_GIT` | `/usr/bin/git` |
//! | `KEELHOST_RESTIC` | `/usr/bin/restic` |
//!
//! Git builds write their contexts to `$KEELHOST_STATE_DIR/builds` (the
//! helper's `--build-dir`) and check out into `$KEELHOST_STATE_DIR/checkouts`.
//! Uploads for app volumes pass through `$KEELHOST_STATE_DIR/uploads` (the
//! helper's `--upload-dir`).
//! Backups stage in `$KEELHOST_STATE_DIR/backup-staging` and keep restic's
//! cache in `$KEELHOST_STATE_DIR/restic-cache`.

use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use kh_deploy::auto_deploy::Pushes;
use kh_deploy::backup::Backups;
use kh_deploy::backup::restic::{Restic, ResticConfig};
use kh_deploy::source::{GitConfig, GitFetcher};
use kh_deploy::{
    AutoDeploy, CloudflareDns, Deployer, DeployerConfig, Dumper, HelperClient, HttpProbe, Images,
    Monitor, MonitorConfig, PlanRunner, Tasks, WebhookNotifier,
};
use kh_metrics::HostCollector;
use kh_secrets::MasterKey;
use kh_store::{MetricsDb, Store};
use tokio::net::TcpListener;
use tokio::sync::{Notify, watch};

const DEFAULT_LISTEN: &str = "127.0.0.1:8470";
const DEFAULT_STATE_DIR: &str = "/var/lib/keelhost";
const DEFAULT_WEB_DIR: &str = "/usr/share/keelhost/web";
const DEFAULT_HELPER_SOCKET: &str = "/run/keelhost/helper.sock";
/// Image pulls can be slow on a small VPS; every other helper call is quick.
const HELPER_TIMEOUT: Duration = Duration::from_secs(600);
/// Longer than the helper's own build limit (20 minutes by default), so a
/// stuck build is reported by the helper rather than cut off here.
const HELPER_BUILD_TIMEOUT: Duration = Duration::from_secs(25 * 60);
/// At or below this much RAM the monitor samples half as often.
const LOW_MEMORY_BYTES: u64 = 1100 * 1024 * 1024;

struct Config {
    listen: SocketAddr,
    state_dir: PathBuf,
    web_dir: Option<PathBuf>,
    helper_socket: PathBuf,
    master_key_file: Option<PathBuf>,
    git: PathBuf,
    restic: PathBuf,
}

fn env_or(name: &str, default: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| default.to_owned())
}

impl Config {
    fn from_env() -> anyhow::Result<Self> {
        let listen: SocketAddr = env_or("KEELHOST_LISTEN", DEFAULT_LISTEN)
            .parse()
            .context("KEELHOST_LISTEN must be an ip:port")?;
        anyhow::ensure!(
            listen.ip().is_loopback(),
            "refusing to listen on non-loopback address {listen}; expose the panel through a tunnel or Cloudflare Access"
        );
        let web_dir = PathBuf::from(env_or("KEELHOST_WEB_DIR", DEFAULT_WEB_DIR));
        Ok(Self {
            listen,
            state_dir: env_or("KEELHOST_STATE_DIR", DEFAULT_STATE_DIR).into(),
            web_dir: web_dir.join("200.html").is_file().then_some(web_dir),
            helper_socket: env_or("KEELHOST_HELPER_SOCKET", DEFAULT_HELPER_SOCKET).into(),
            master_key_file: std::env::var_os("KEELHOST_MASTER_KEY_FILE").map(PathBuf::from),
            git: env_or("KEELHOST_GIT", "/usr/bin/git").into(),
            restic: env_or("KEELHOST_RESTIC", "/usr/bin/restic").into(),
        })
    }
}

fn clock() -> Arc<dyn Fn() -> i64 + Send + Sync> {
    Arc::new(kh_store::now)
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // `keelhost openapi` prints the API document for the web client
    // generator (`bun run gen:api`) and exits.
    if std::env::args().nth(1).as_deref() == Some("openapi") {
        return print_openapi();
    }
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let cfg = Config::from_env()?;
    let key = Arc::new(
        MasterKey::load(cfg.master_key_file.as_deref())
            .context("loading the master key (systemd credential or KEELHOST_MASTER_KEY_FILE)")?,
    );
    let db = cfg.state_dir.join("state.db");
    let store = Arc::new(Store::open(&db).with_context(|| format!("opening {}", db.display()))?);
    let metrics_path = cfg.state_dir.join("metrics.db");
    let metrics = Arc::new(
        MetricsDb::open(&metrics_path)
            .with_context(|| format!("opening {}", metrics_path.display()))?,
    );
    let jobs = Arc::new(Notify::new());
    let helper = Arc::new(
        HelperClient::new(cfg.helper_socket.clone(), HELPER_TIMEOUT)
            .with_build_timeout(HELPER_BUILD_TIMEOUT),
    );

    let fetcher = GitFetcher::new(GitConfig {
        git: cfg.git.clone(),
        work_dir: cfg.state_dir.join("checkouts"),
        ..GitConfig::default()
    });
    let pushes = Arc::new(Pushes::default());
    let auto_deploy = AutoDeploy {
        store: store.clone(),
        key: key.clone(),
        fetcher: fetcher.clone(),
        jobs: jobs.clone(),
        pushes: pushes.clone(),
        clock: clock(),
    };
    let repos = Arc::new(fetcher.clone());
    let restic = Restic::new(ResticConfig {
        restic: cfg.restic.clone(),
        cache_dir: cfg.state_dir.join("restic-cache"),
        ..ResticConfig::default()
    });
    let backups = Backups::new(
        store.clone(),
        key.clone(),
        Arc::new(restic),
        cfg.state_dir.join("backup-staging"),
        clock(),
    );
    backups.include_databases(Arc::new(Dumper {
        store: store.clone(),
        helper: helper.clone(),
        clock: clock(),
    }));
    // The same client: the helper has a connection for each volume.
    backups.include_volumes(helper.clone());
    backups
        .recover()
        .context("cleaning up after an interrupted backup")?;
    let volumes_changed = Arc::new(Notify::new());
    let deployer = Deployer {
        store: store.clone(),
        key: key.clone(),
        helper: helper.clone(),
        dns: CloudflareDns {
            store: store.clone(),
            key: key.clone(),
            api_base: kh_cloudflare::API_BASE.to_owned(),
        },
        probe: HttpProbe::default(),
        fetcher,
        config: DeployerConfig {
            build_dir: cfg.state_dir.join("builds"),
            ..DeployerConfig::default()
        },
        clock: clock(),
        backups: Some(backups.clone()),
        volumes_changed: volumes_changed.clone(),
    };
    let worker = kh_jobs::Worker::new(store.clone(), Arc::new(deployer), jobs.clone(), clock());

    let listener = TcpListener::bind(cfg.listen)
        .await
        .with_context(|| format!("binding {}", cfg.listen))?;
    let public = bind_public().await;
    let config = kh_api::ApiConfig {
        web_dir: cfg.web_dir.clone(),
        public_api: public.is_some(),
        ..kh_api::ApiConfig::default()
    };
    let notifier = Arc::new(WebhookNotifier {
        store: store.clone(),
        key: key.clone(),
    });
    let tasks = Tasks::new(
        store.clone(),
        key.clone(),
        helper.clone(),
        notifier.clone(),
        clock(),
    );
    tasks
        .recover()
        .context("cleaning up after interrupted tasks")?;
    let monitor = Monitor::new(
        store.clone(),
        metrics.clone(),
        helper.clone(),
        notifier,
        clock(),
        MonitorConfig {
            volumes_changed,
            ..monitor_config()
        },
        HostCollector::new("/proc", cfg.state_dir.clone()),
    )
    .context("starting the monitor")?;
    let interrupted = store.fail_interrupted_assistant_runs(kh_store::now())?;
    if interrupted > 0 {
        tracing::warn!("an assistant run was interrupted by a restart");
    }
    let plans = PlanRunner {
        store: store.clone(),
        jobs: jobs.clone(),
        approved: Arc::new(Notify::new()),
        clock: clock(),
    };
    let images = Images {
        store: store.clone(),
        helper: helper.clone(),
    };
    let settle = {
        let (store, helper, listening) = (store.clone(), helper.clone(), public.is_some());
        async move { kh_deploy::settle_public_api(&store, &*helper, listening).await }
    };
    let state = kh_api::AppState::new(store, metrics, key, clock(), jobs, config)
        .with_backups(backups.clone())
        .with_logs(helper.clone())
        .with_images(Arc::new(images))
        .with_tasks(Arc::new(tasks.clone()))
        .with_repos(repos)
        .with_firewall(helper.clone())
        .with_plan_signal(plans.approved.clone())
        .with_pushes(pushes)
        .with_files(helper, cfg.state_dir.join("uploads"))
        .context("preparing the upload directory")?;

    let (stop_tx, stop_rx) = watch::channel(false);
    let loops = [
        tokio::spawn(monitor.run(stopped(stop_rx.clone()))),
        tokio::spawn(backups.run_schedule(stopped(stop_rx.clone()))),
        tokio::spawn(tasks.run_schedule(stopped(stop_rx.clone()))),
        tokio::spawn(auto_deploy.run(stopped(stop_rx.clone()))),
        tokio::spawn(plans.run(stopped(stop_rx.clone()))),
        tokio::spawn(settle),
        tokio::spawn(serve_public(
            public,
            state.clone(),
            stopped(stop_rx.clone()),
        )),
    ];
    let worker_task = tokio::spawn(async move {
        if let Err(e) = worker.run(stopped(stop_rx)).await {
            tracing::error!(error = %e, "job worker stopped");
        }
    });

    tracing::info!(listen = %cfg.listen, web = cfg.web_dir.is_some(), "keelhost listening");
    kh_api::serve(listener, state, shutdown_signal())
        .await
        .context("serving the API")?;

    let _ = stop_tx.send(true);
    let _ = worker_task.await;
    for l in loops {
        let _ = l.await;
    }
    Ok(())
}

/// The listener behind the public address. The panel also runs without it:
/// when another program has the port, only that address stays closed.
async fn bind_public() -> Option<TcpListener> {
    let at = SocketAddr::from((Ipv4Addr::LOCALHOST, kh_api::PUBLIC_PORT));
    match TcpListener::bind(at).await {
        Ok(l) => Some(l),
        Err(e) => {
            tracing::error!(listen = %at, error = %e, "the public address stays closed");
            None
        }
    }
}

async fn serve_public(
    listener: Option<TcpListener>,
    state: kh_api::AppState,
    stop: impl Future<Output = ()> + Send + 'static,
) {
    if let Some(listener) = listener
        && let Err(e) = kh_api::serve_public(listener, state, stop).await
    {
        tracing::error!(error = %e, "the public address stopped answering");
    }
}

/// Resolves when the panel shuts down.
async fn stopped(mut stop: watch::Receiver<bool>) {
    while stop.changed().await.is_ok() && !*stop.borrow() {}
}

/// Samples less often on hosts with about 1 GiB of RAM or less.
fn monitor_config() -> MonitorConfig {
    let total = std::fs::read_to_string("/proc/meminfo")
        .ok()
        .and_then(|t| kh_metrics::host::parse_meminfo(&t))
        .map_or(u64::MAX, |m| m.total);
    if total <= LOW_MEMORY_BYTES {
        MonitorConfig::default().low_memory()
    } else {
        MonitorConfig::default()
    }
}

#[allow(clippy::print_stdout, reason = "the document is this command's output")]
fn print_openapi() -> anyhow::Result<()> {
    println!("{}", kh_api::openapi().to_pretty_json()?);
    Ok(())
}

async fn shutdown_signal() {
    use tokio::signal::unix::{SignalKind, signal};
    match signal(SignalKind::terminate()) {
        Ok(mut term) => {
            tokio::select! {
                _ = term.recv() => {}
                _ = tokio::signal::ctrl_c() => {}
            }
        }
        Err(_) => {
            let _ = tokio::signal::ctrl_c().await;
        }
    }
    tracing::info!("shutting down");
}
