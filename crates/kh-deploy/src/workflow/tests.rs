#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Mutex;

use kh_core::JobKind;
use kh_protocol::{ErrorCode, ImageDigest, RouteChange};
use kh_store::apps::{AppLimits, AppVolume, NewApp};

use super::*;
use crate::NoDns;
use crate::source::{Fetched, RepoAccess};

mod disk;
mod restore;

const DIGEST: &str = "sha256:1111111111111111111111111111111111111111111111111111111111111111";
const BUILT: &str = "sha256:2222222222222222222222222222222222222222222222222222222222222222";

#[derive(Default)]
struct FakeHelper {
    ops: Mutex<Vec<Operation>>,
    refuse: Mutex<Option<&'static str>>,
    /// When set, a build fails with this message (as the helper words it).
    build_error: Mutex<Option<String>>,
    /// Whether the build context existed when the build was asked for.
    context_seen: Mutex<Option<bool>>,
    build_dir: Mutex<Option<std::path::PathBuf>>,
    /// How many looks a database takes to get ready.
    not_ready: Mutex<u32>,
    /// The containers are gone, as on a new server.
    missing: Mutex<bool>,
    /// The size volumes have, if it is not the one asked for.
    volume_mib: Mutex<Option<u32>>,
    /// Refuses with this code, instead of an invariant's.
    refuse_code: Mutex<Option<ErrorCode>>,
    /// Numbers the images it builds, so each build is another one.
    builds: Mutex<Option<u8>>,
}

impl FakeHelper {
    fn names(&self) -> Vec<&'static str> {
        self.ops
            .lock()
            .unwrap()
            .iter()
            .map(Operation::name)
            .collect()
    }
}

impl Helper for FakeHelper {
    async fn call(&self, op: Operation) -> Result<OkDetail, HelperError> {
        let name = op.name();
        self.ops.lock().unwrap().push(op.clone());
        if *self.refuse.lock().unwrap() == Some(name) {
            return Err(HelperError::Refused {
                op: name,
                code: (*self.refuse_code.lock().unwrap()).unwrap_or(ErrorCode::InvariantViolation),
                message: "refused by test".into(),
            });
        }
        Ok(match op {
            Operation::DockerBuildImage(b) => {
                let dir = self.build_dir.lock().unwrap().clone().unwrap();
                let ctx = dir.join(b.app.as_str()).join(format!("{}.tar", b.build));
                *self.context_seen.lock().unwrap() = Some(ctx.exists());
                if let Some(m) = self.build_error.lock().unwrap().clone() {
                    return Err(HelperError::Refused {
                        op: name,
                        code: ErrorCode::Upstream,
                        message: m,
                    });
                }
                let mut builds = self.builds.lock().unwrap();
                let id = match builds.as_mut() {
                    Some(n) => {
                        *n += 1;
                        format!("sha256:{n:064x}")
                    }
                    None => BUILT.to_owned(),
                };
                OkDetail::ImageBuilt {
                    image: ImageRef::built(&b.app, &ImageDigest::parse(&id).unwrap()),
                    log: vec!["Step 1/1 : FROM nginx".into(), "Successfully built".into()],
                }
            }
            Operation::DockerPullImage(_) => OkDetail::ImagePulled {
                digest: ImageDigest::parse(DIGEST).unwrap(),
            },
            Operation::DockerEnsureNetwork(_) => OkDetail::NetworkReady {
                network: "kh-net-blog".into(),
                created: true,
            },
            Operation::DockerRunApp(r) => OkDetail::AppStarted {
                container: format!("kh-{}-{}", r.app.as_str(), r.deployment),
                container_id: "c".into(),
            },
            Operation::CaddyApplyRoute(_) => OkDetail::RouteApplied {
                route_id: "kh-route-blog".into(),
                change: RouteChange::Created,
            },
            Operation::CaddyRemoveRoute(_) => OkDetail::RouteRemoved { existed: true },
            Operation::CaddySetPublicApi(a) => match a.host {
                Some(_) => OkDetail::RouteApplied {
                    route_id: "kh-public-api".into(),
                    change: RouteChange::Created,
                },
                None => OkDetail::RouteRemoved { existed: true },
            },
            Operation::DockerAppStatus(_) => OkDetail::AppStatus {
                state: if *self.missing.lock().unwrap() {
                    kh_protocol::ContainerState::Missing
                } else {
                    kh_protocol::ContainerState::Running
                },
                restart_count: 0,
                oom_killed: false,
            },
            Operation::DockerStopApp(_) => OkDetail::ContainerStopped { was_running: true },
            Operation::DockerStartApp(_) => OkDetail::ContainerStarted { was_running: false },
            Operation::DockerRemoveAppContainer(_) => OkDetail::AppRemoved { existed: true },
            Operation::VolumeEnsure(v) => OkDetail::VolumeReady {
                created: true,
                size_bytes: u64::from(self.volume_mib.lock().unwrap().unwrap_or(v.size_mib)) << 20,
            },
            Operation::VolumeGrow(v) => OkDetail::VolumeReady {
                created: false,
                size_bytes: u64::from(v.size_mib) << 20,
            },
            Operation::VolumeDestroy(_) => OkDetail::VolumeDestroyed { existed: true },
            Operation::DockerCleanImages(_) => OkDetail::ImagesCleaned {
                removed: 1,
                freed_bytes: 1,
                images: 1,
                total_bytes: 1,
            },
            Operation::DatabaseRun(_) | Operation::CacheRun(_) => OkDetail::AppStarted {
                container: "kh-db-blog".into(),
                container_id: "c".into(),
            },
            Operation::DatabaseStatus(_) | Operation::CacheStatus(_) => {
                let mut left = self.not_ready.lock().unwrap();
                let ready = *left == 0;
                *left = left.saturating_sub(1);
                OkDetail::DatabaseStatus {
                    state: kh_protocol::ContainerState::Running,
                    ready,
                    oom_killed: false,
                    lines: vec![kh_protocol::LogLine {
                        stream: kh_protocol::LogStream::Stderr,
                        at: String::new(),
                        text: "still starting".into(),
                    }],
                }
            }
            Operation::DatabaseDump(_) => OkDetail::DatabaseDumped { size: 9 },
            Operation::DatabaseRemove(_) | Operation::CacheRemove(_) => {
                OkDetail::AppRemoved { existed: true }
            }
            _ => OkDetail::Pong,
        })
    }
}

struct FixedProbe(bool);

impl Probe for FixedProbe {
    async fn wait_healthy(&self, _: u16, _: Duration) -> Result<(), String> {
        if self.0 {
            Ok(())
        } else {
            Err("connection refused".into())
        }
    }
}

/// Writes a small context where the panel would, or fails as told.
#[derive(Default)]
struct FakeFetcher {
    fail: Mutex<Option<FetchError>>,
    requests: Mutex<Vec<FetchRequest>>,
}

impl Fetcher for FakeFetcher {
    async fn fetch(&self, req: FetchRequest) -> Result<Fetched, FetchError> {
        self.requests.lock().unwrap().push(req.clone());
        if let Some(e) = self.fail.lock().unwrap().take() {
            return Err(e);
        }
        std::fs::create_dir_all(req.dest.parent().unwrap()).unwrap();
        std::fs::write(&req.dest, b"tar").unwrap();
        let (dockerfile, port, notes) = match &req.kind {
            ContextKind::Dockerfile(p) => (p.clone(), None, vec![]),
            ContextKind::StaticSite => (crate::source::STATIC_DOCKERFILE.to_owned(), None, vec![]),
            ContextKind::Detect(hints) => (
                "Dockerfile".to_owned(),
                hints.port.or(Some(3000)),
                vec!["found an app for Node.js 26".to_owned()],
            ),
        };
        Ok(Fetched {
            commit: "0123456789abcdef0123456789abcdef01234567".into(),
            context: crate::source::Packaged {
                dockerfile,
                packed: crate::source::Packed {
                    files: 3,
                    bytes: 100,
                    skipped_links: 1,
                },
                port,
                notes,
            },
        })
    }

    async fn latest_commit(
        &self,
        _: &GitUrl,
        _: &str,
        _: Option<&RepoAccess>,
    ) -> Result<String, FetchError> {
        unreachable!("a deploy clones; it does not ask for the commit first")
    }
}

type TestDeployer = Deployer<FakeHelper, NoDns, FixedProbe, Arc<FakeFetcher>>;

impl Fetcher for Arc<FakeFetcher> {
    async fn fetch(&self, req: FetchRequest) -> Result<Fetched, FetchError> {
        self.as_ref().fetch(req).await
    }

    async fn latest_commit(
        &self,
        url: &GitUrl,
        branch: &str,
        access: Option<&RepoAccess>,
    ) -> Result<String, FetchError> {
        self.as_ref().latest_commit(url, branch, access).await
    }
}

fn setup(healthy: bool) -> (TestDeployer, Arc<Store>, Arc<FakeHelper>) {
    let (d, store, helper, _, _) = setup_with(
        healthy,
        r#"{"kind":"oci_image","reference":"nginxinc/nginx-unprivileged:alpine"}"#,
    );
    (d, store, helper)
}

fn setup_with(
    healthy: bool,
    source_json: &str,
) -> (
    TestDeployer,
    Arc<Store>,
    Arc<FakeHelper>,
    Arc<FakeFetcher>,
    tempfile::TempDir,
) {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let key = Arc::new(MasterKey::generate().unwrap());
    let builds = tempfile::tempdir().unwrap();
    store
        .create_app(
            &NewApp {
                slug: "blog",
                source_json,
                internal_port: 8080,
                limits: AppLimits::default(),
                domains: &["blog.example.com".to_owned()],
                volume: None,
            },
            1,
        )
        .unwrap();
    let sealed = key.seal(&env_scope("blog"), "GREETING", b"hello").unwrap();
    store
        .put_secret(&env_scope("blog"), "GREETING", &sealed, 1)
        .unwrap();
    let helper = Arc::new(FakeHelper::default());
    *helper.build_dir.lock().unwrap() = Some(builds.path().to_owned());
    let fetcher = Arc::new(FakeFetcher::default());
    let d = Deployer {
        store: store.clone(),
        key,
        helper: helper.clone(),
        dns: NoDns,
        probe: FixedProbe(healthy),
        fetcher: fetcher.clone(),
        config: DeployerConfig {
            build_dir: builds.path().to_owned(),
            ..DeployerConfig::default()
        },
        clock: Arc::new(|| 100),
        backups: None,
        volumes_changed: Arc::default(),
    };
    (d, store, helper, fetcher, builds)
}

fn job(kind: &JobKind) -> JobRow {
    JobRow {
        id: 1,
        kind_json: serde_json::to_string(kind).unwrap(),
        app_slug: Some("blog".into()),
        state: "running".into(),
        attempts: 1,
        last_error: None,
        created_at: 0,
        updated_at: 0,
    }
}

fn deploy() -> JobRow {
    job(&JobKind::Deploy {
        app: AppSlug::parse("blog").unwrap(),
    })
}

#[tokio::test]
async fn blue_green_deploy_switches_route_then_removes_old() {
    let (d, store, helper) = setup(true);
    d.run(&deploy()).await.unwrap();
    assert_eq!(
        helper.names(),
        [
            "docker.ensure_network",
            "docker.pull_image",
            "docker.run_app",
            "caddy.apply_route"
        ]
    );
    let first = store.live_deployment("blog").unwrap().unwrap();
    assert_eq!(first.host_port, Some(20000));
    {
        let ops = helper.ops.lock().unwrap();
        let Operation::DockerRunApp(run) = &ops[2] else {
            panic!("expected run_app")
        };
        assert!(run.image.is_pinned(), "containers run the pulled digest");
        assert_eq!(run.env[0].value.expose(), "hello");
        let Operation::CaddyApplyRoute(route) = &ops[3] else {
            panic!("expected apply_route")
        };
        assert_eq!(route.upstream, Upstream::Loopback { port: 20000 });
    }

    helper.ops.lock().unwrap().clear();
    d.run(&deploy()).await.unwrap();
    assert_eq!(helper.names().last(), Some(&"docker.remove_app_container"));
    let ops = helper.ops.lock().unwrap();
    let Some(Operation::DockerRemoveAppContainer(old)) = ops.last() else {
        panic!("expected remove")
    };
    assert_eq!(old.deployment, u64::try_from(first.id).unwrap());
    let live = store.live_deployment("blog").unwrap().unwrap();
    assert_eq!(
        live.host_port,
        Some(20001),
        "new port while the old one still serves"
    );
}

#[tokio::test]
async fn failed_health_check_keeps_the_old_route() {
    let (d, store, helper) = setup(false);
    let err = d.run(&deploy()).await.unwrap_err();
    assert!(!err.retryable);
    assert!(err.message.contains("did not answer"));
    let names = helper.names();
    assert!(!names.contains(&"caddy.apply_route"), "route never moved");
    assert_eq!(names.last(), Some(&"docker.remove_app_container"));
    assert!(store.live_deployment("blog").unwrap().is_none());
    assert_eq!(
        store.deployments("blog", 1).unwrap()[0].state,
        state::FAILED
    );
}

#[tokio::test]
async fn helper_refusals_are_permanent_and_unavailability_is_transient() {
    let (d, _, helper) = setup(true);
    *helper.refuse.lock().unwrap() = Some("docker.run_app");
    let err = d.run(&deploy()).await.unwrap_err();
    assert!(!err.retryable);
    assert!(helper_fail(HelperError::Unavailable("gone".into())).retryable);
}

#[tokio::test]
async fn remove_app_removes_route_containers_and_record() {
    let (d, store, helper) = setup(true);
    d.run(&deploy()).await.unwrap();
    helper.ops.lock().unwrap().clear();
    let remove = JobKind::RemoveApp {
        app: AppSlug::parse("blog").unwrap(),
    };
    d.run(&job(&remove)).await.unwrap();
    assert_eq!(
        helper.names(),
        [
            "caddy.remove_route",
            "docker.remove_app_container",
            "docker.clean_images"
        ]
    );
    assert!(store.app("blog").unwrap().is_none());
    assert!(store.secrets(&env_scope("blog")).unwrap().is_empty());
}

#[tokio::test]
async fn the_public_address_follows_the_setting() {
    let (d, store, helper) = setup(true);
    let hosts = || {
        let mut ops = helper.ops.lock().unwrap();
        let host = |op: Operation| match op {
            Operation::CaddySetPublicApi(a) => a.host.map(|h| h.as_str().to_owned()),
            other => panic!("{other:?}"),
        };
        ops.drain(..).map(host).collect::<Vec<_>>()
    };
    let apply = job(&JobKind::ApplyPublicApi);
    d.run(&apply).await.unwrap();
    assert_eq!(hosts(), [None]);
    // Nothing to do when the panel starts without one.
    settle_public_api(&store, &*d.helper, true).await;
    assert!(hosts().is_empty());

    let key = settings::PUBLIC_API_HOST;
    store.set_setting(key, "hooks.example.com").unwrap();
    d.run(&apply).await.unwrap();
    settle_public_api(&store, &*d.helper, true).await;
    let open = Some("hooks.example.com".to_owned());
    assert_eq!(hosts(), [open.clone(), open]);
    // Another program has the port: nothing may lead there.
    settle_public_api(&store, &*d.helper, false).await;
    assert_eq!(hosts(), [None]);

    *helper.refuse.lock().unwrap() = Some("caddy.set_public_api");
    assert!(!d.run(&apply).await.unwrap_err().retryable);
}

const GIT_SOURCE: &str = r#"{"kind":"git_dockerfile","url":"https://git.example.com/team/blog.git","branch":"main","dockerfile":"docker/web.Dockerfile"}"#;

#[tokio::test]
async fn git_source_is_fetched_built_and_run_by_image_id() {
    let (d, store, helper, fetcher, builds) = setup_with(true, GIT_SOURCE);
    d.run(&deploy()).await.unwrap();
    assert_eq!(
        helper.names(),
        [
            "docker.ensure_network",
            "docker.build_image",
            "docker.run_app",
            "caddy.apply_route"
        ]
    );
    let req = fetcher.requests.lock().unwrap()[0].clone();
    assert_eq!(req.url.as_str(), "https://git.example.com/team/blog.git");
    assert_eq!(
        req.kind,
        ContextKind::Dockerfile("docker/web.Dockerfile".into())
    );
    let live = store.live_deployment("blog").unwrap().unwrap();
    assert_eq!(
        req.dest,
        builds.path().join(format!("blog/{}.tar", live.id))
    );
    // The helper saw the context; it is gone afterwards.
    assert_eq!(*helper.context_seen.lock().unwrap(), Some(true));
    assert!(!req.dest.exists());
    {
        let ops = helper.ops.lock().unwrap();
        let Operation::DockerBuildImage(b) = &ops[1] else {
            panic!("expected build")
        };
        assert_eq!(b.dockerfile.as_str(), "docker/web.Dockerfile");
        assert_eq!(b.build, u64::try_from(live.id).unwrap());
        let Operation::DockerRunApp(run) = &ops[2] else {
            panic!("expected run_app")
        };
        assert_eq!(run.image.as_str(), format!("keelhost.invalid/blog@{BUILT}"));
    }
    assert_eq!(live.image_digest.as_deref(), Some(BUILT));
    assert_eq!(
        live.source_commit.as_deref(),
        Some("0123456789abcdef0123456789abcdef01234567")
    );
    let log = store.build_log("blog", live.id).unwrap().unwrap();
    assert!(log.contains("1 symbolic links"), "{log}");
    assert!(log.contains("Successfully built"), "{log}");
    // Another app cannot read this app's log by id.
    assert_eq!(store.build_log("shop", live.id).unwrap(), None);
}

#[tokio::test]
async fn static_sites_build_the_generated_dockerfile() {
    let (d, _, helper, fetcher, _builds) = setup_with(
        true,
        r#"{"kind":"static_site","url":"https://git.example.com/team/site.git","branch":"gh-pages"}"#,
    );
    d.run(&deploy()).await.unwrap();
    assert_eq!(
        fetcher.requests.lock().unwrap()[0].kind,
        ContextKind::StaticSite
    );
    let ops = helper.ops.lock().unwrap();
    let Operation::DockerBuildImage(b) = &ops[1] else {
        panic!("expected build")
    };
    assert_eq!(b.dockerfile.as_str(), crate::source::STATIC_DOCKERFILE);
}

const AUTO: &str =
    r#"{"kind":"git_auto","url":"https://git.example.com/team/shop.git","branch":"main"}"#;

/// The value of `PORT` in the last container that was started.
fn port_told(helper: &FakeHelper) -> Vec<String> {
    let ops = helper.ops.lock().unwrap();
    let run = ops.iter().rev().find_map(|op| match op {
        Operation::DockerRunApp(run) => Some(run),
        _ => None,
    });
    let env = &run.unwrap().env;
    env.iter()
        .filter(|e| e.name.as_str() == "PORT")
        .map(|e| e.value.expose().to_owned())
        .collect()
}

#[tokio::test]
async fn a_port_that_was_found_out_is_used_and_told() {
    let (d, store, helper, fetcher, _builds) = setup_with(true, AUTO);
    // The owner's own value would point the app somewhere else.
    let sealed = d.key.seal(&env_scope("blog"), "PORT", b"9999").unwrap();
    store
        .put_secret(&env_scope("blog"), "PORT", &sealed, 1)
        .unwrap();
    d.run(&deploy()).await.unwrap();
    assert_eq!(
        fetcher.requests.lock().unwrap()[0].kind,
        ContextKind::Detect(kh_core::source::BuildHints::default())
    );
    let live = store.live_deployment("blog").unwrap().unwrap();
    assert_eq!(live.container_port, Some(3000));
    assert_eq!(store.app("blog").unwrap().unwrap().internal_port, 3000);
    assert_eq!(port_told(&helper), ["3000"]);
    let log = store.build_log("blog", live.id).unwrap().unwrap();
    assert!(
        log.starts_with("note: found an app for Node.js 26\n"),
        "{log}"
    );
}

#[tokio::test]
async fn other_sources_keep_their_own_port_variable() {
    let (d, store, helper, _, _builds) = setup_with(true, GIT_SOURCE);
    let sealed = d.key.seal(&env_scope("blog"), "PORT", b"9999").unwrap();
    store
        .put_secret(&env_scope("blog"), "PORT", &sealed, 1)
        .unwrap();
    d.run(&deploy()).await.unwrap();
    assert_eq!(port_told(&helper), ["9999"]);
    assert_eq!(store.app("blog").unwrap().unwrap().internal_port, 8080);
}

#[tokio::test]
async fn a_build_without_enough_memory_says_so() {
    let (d, _, helper, _, _builds) = setup_with(true, AUTO);
    *helper.build_error.lock().unwrap() = Some(format!(
        "image build failed: The command 'x' returned a non-zero code: 137{}Killed",
        OkDetail::BUILD_LOG_MARKER
    ));
    let err = d.run(&deploy()).await.unwrap_err();
    assert!(err.message.contains("1024 MiB"), "{}", err.message);
}

#[tokio::test]
async fn a_failed_build_is_permanent_and_keeps_its_output() {
    let (d, store, helper, _, builds) = setup_with(true, GIT_SOURCE);
    *helper.build_error.lock().unwrap() = Some(format!(
        "image build failed: COPY failed{}Step 2/3 : COPY missing /x",
        OkDetail::BUILD_LOG_MARKER
    ));
    let err = d.run(&deploy()).await.unwrap_err();
    assert!(!err.retryable, "{err:?}");
    assert_eq!(err.message, "image build failed: COPY failed");
    let dep = &store.deployments("blog", 1).unwrap()[0];
    assert_eq!(dep.state, state::FAILED);
    let log = store.build_log("blog", dep.id).unwrap().unwrap();
    assert!(log.contains("COPY missing"), "{log}");
    assert!(!helper.names().contains(&"docker.run_app"));
    assert_eq!(
        std::fs::read_dir(builds.path().join("blog"))
            .unwrap()
            .count(),
        0
    );
}

#[tokio::test]
async fn an_unreachable_daemon_during_a_build_is_retried() {
    let (d, _, helper, _, _builds) = setup_with(true, GIT_SOURCE);
    *helper.build_error.lock().unwrap() = Some("Docker API: connection refused".into());
    let err = d.run(&deploy()).await.unwrap_err();
    assert!(err.retryable, "{err:?}");
}

#[tokio::test]
async fn fetch_errors_stop_before_the_helper_builds() {
    let (d, store, helper, fetcher, _builds) = setup_with(true, GIT_SOURCE);
    *fetcher.fail.lock().unwrap() = Some(FetchError::Source(
        "Dockerfile line 2: ADD from a URL is not allowed".into(),
    ));
    let err = d.run(&deploy()).await.unwrap_err();
    assert!(!err.retryable);
    assert!(err.message.contains("ADD from a URL"), "{}", err.message);
    assert!(!helper.names().contains(&"docker.build_image"));
    assert_eq!(
        store.deployments("blog", 1).unwrap()[0].state,
        state::FAILED
    );
    *fetcher.fail.lock().unwrap() = Some(FetchError::Timeout(Duration::from_secs(1)));
    assert!(d.run(&deploy()).await.unwrap_err().retryable);
}

#[tokio::test]
async fn a_private_repository_is_cloned_with_its_token() {
    let (d, store, _, fetcher, _builds) = setup_with(true, GIT_SOURCE);
    let source: Source = serde_json::from_str(GIT_SOURCE).unwrap();
    let (url, _) = source.repository().unwrap();
    d.run(&deploy()).await.unwrap();
    let token = RepoAccess::parse(&url, None, "a-good-token").unwrap();
    access::save(&store, &d.key, "blog", &url, &token, 1).unwrap();
    d.run(&deploy()).await.unwrap();
    let with_token: Vec<bool> = fetcher
        .requests
        .lock()
        .unwrap()
        .iter()
        .map(|r| r.access.is_some())
        .collect();
    assert_eq!(with_token, [false, true]);

    // The host's refusal reaches the deployment and is not tried again.
    *fetcher.fail.lock().unwrap() = Some(FetchError::Access {
        host: "git.example.com".into(),
        with_token: true,
    });
    let err = d.run(&deploy()).await.unwrap_err();
    assert!(!err.retryable);
    let row = &store.deployments("blog", 1).unwrap()[0];
    let shown = row.error.as_deref().unwrap();
    assert!(shown.contains("did not accept the access token"), "{shown}");

    // The token goes with the app.
    store.delete_app("blog").unwrap();
    assert!(
        store
            .secret_names(&access::git_scope("blog"))
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn an_app_with_a_volume_gets_it_before_it_runs() {
    let (d, store, helper) = setup(true);
    let v = AppVolume {
        path: "/var/lib/data".into(),
        size_mib: 512,
    };
    store.set_app_volume("blog", &v, 2).unwrap();
    d.run(&deploy()).await.unwrap();
    assert_eq!(
        helper.names(),
        [
            "docker.ensure_network",
            "docker.pull_image",
            "volume.ensure",
            "docker.run_app",
            "caddy.apply_route"
        ]
    );
    let ops = helper.ops.lock().unwrap();
    let Operation::VolumeEnsure(ensure) = &ops[2] else {
        panic!("expected volume.ensure")
    };
    assert_eq!(ensure.size_mib, 512);
    let Operation::DockerRunApp(run) = &ops[3] else {
        panic!("expected run_app")
    };
    assert_eq!(
        run.volume.as_ref().map(MountPath::as_str),
        Some("/var/lib/data")
    );
}

#[tokio::test]
async fn a_volume_that_cannot_be_made_stops_the_deploy_before_run() {
    let (d, store, helper) = setup(true);
    let v = AppVolume {
        path: "/data".into(),
        size_mib: 512,
    };
    store.set_app_volume("blog", &v, 2).unwrap();
    *helper.refuse.lock().unwrap() = Some("volume.ensure");
    assert!(d.run(&deploy()).await.is_err());
    assert!(!helper.names().contains(&"docker.run_app"));
    assert!(store.live_deployment("blog").unwrap().is_none());
}

fn rollback(to: i64) -> JobRow {
    job(&JobKind::Rollback {
        app: AppSlug::parse("blog").unwrap(),
        to: kh_core::DeploymentId(u64::try_from(to).unwrap()),
    })
}

fn last_run(helper: &FakeHelper) -> RunApp {
    let ops = helper.ops.lock().unwrap();
    ops.iter()
        .rev()
        .find_map(|op| match op {
            Operation::DockerRunApp(run) => Some(run.clone()),
            _ => None,
        })
        .unwrap()
}

/// Deploys twice, with another image, port and limit the second time.
async fn two_versions(d: &TestDeployer, store: &Store) -> (i64, i64) {
    d.run(&deploy()).await.unwrap();
    let first = store.live_deployment("blog").unwrap().unwrap().id;
    let new = kh_store::app_edit::AppSettings {
        source_json: r#"{"kind":"oci_image","reference":"ghcr.io/acme/other:2"}"#,
        internal_port: 9000,
        limits: AppLimits {
            memory_mib: 512,
            ..AppLimits::default()
        },
    };
    store.update_app("blog", &new, 2).unwrap();
    d.run(&deploy()).await.unwrap();
    let second = store.live_deployment("blog").unwrap().unwrap().id;
    (first, second)
}

#[tokio::test]
async fn rollback_runs_the_old_image_and_port_with_current_settings() {
    let (d, store, helper) = setup(true);
    let (first, second) = two_versions(&d, &store).await;
    assert_eq!(last_run(&helper).container_port, 9000);
    helper.ops.lock().unwrap().clear();

    d.run(&rollback(first)).await.unwrap();
    assert_eq!(
        helper.names(),
        [
            "docker.ensure_network",
            "docker.pull_image",
            "docker.run_app",
            "caddy.apply_route",
            "docker.remove_app_container"
        ]
    );
    let run = last_run(&helper);
    assert_eq!(
        run.image.as_str(),
        format!("nginxinc/nginx-unprivileged@{DIGEST}")
    );
    assert_eq!(run.container_port, 8080);
    assert_eq!(run.limits.memory_mib, 512);
    assert_eq!(run.env[0].value.expose(), "hello");
    let live = store.live_deployment("blog").unwrap().unwrap();
    assert_eq!(live.rollback_of, Some(first));
    assert_eq!(live.container_port, Some(8080));
    assert!(store.deployment(second).unwrap().unwrap().can_roll_back());
}

#[tokio::test]
async fn a_failed_rollback_keeps_the_live_version() {
    let (mut d, store, helper) = setup(true);
    let (first, second) = two_versions(&d, &store).await;
    helper.ops.lock().unwrap().clear();
    d.probe = FixedProbe(false);
    assert!(d.run(&rollback(first)).await.is_err());
    assert!(!helper.names().contains(&"caddy.apply_route"));
    assert_eq!(store.live_deployment("blog").unwrap().unwrap().id, second);
}

#[tokio::test]
async fn rollback_uses_the_local_image_when_the_registry_refuses() {
    let (d, store, helper) = setup(true);
    let (first, _) = two_versions(&d, &store).await;
    *helper.refuse.lock().unwrap() = Some("docker.pull_image");
    d.run(&rollback(first)).await.unwrap();
}

#[tokio::test]
async fn rollback_never_pulls_or_builds_a_local_build() {
    let (d, store, helper, fetcher, _dir) = setup_with(
        true,
        r#"{"kind":"static_site","url":"https://github.com/acme/site","branch":"main"}"#,
    );
    d.run(&deploy()).await.unwrap();
    let first = store.live_deployment("blog").unwrap().unwrap().id;
    d.run(&deploy()).await.unwrap();
    helper.ops.lock().unwrap().clear();
    fetcher.requests.lock().unwrap().clear();
    d.run(&rollback(first)).await.unwrap();
    assert!(fetcher.requests.lock().unwrap().is_empty());
    let names = helper.names();
    assert!(!names.contains(&"docker.pull_image") && !names.contains(&"docker.build_image"));
    assert_eq!(
        last_run(&helper).image.as_str(),
        format!("keelhost.invalid/blog@{BUILT}")
    );
}

#[tokio::test]
async fn rollback_refuses_what_never_worked_or_is_not_the_apps() {
    let (d, store, helper) = setup(true);
    let (_, live) = two_versions(&d, &store).await;
    let failed = store.create_deployment("blog", 5).unwrap();
    store.fail_deployment(failed, "no", 6).unwrap();
    store
        .create_app(
            &NewApp {
                slug: "shop",
                source_json: r#"{"kind":"oci_image","reference":"nginx:1"}"#,
                internal_port: 80,
                limits: AppLimits::default(),
                domains: &[],
                volume: None,
            },
            1,
        )
        .unwrap();
    let other = store.create_deployment("shop", 7).unwrap();
    helper.ops.lock().unwrap().clear();
    for id in [live, failed, other, 999] {
        let err = d.run(&rollback(id)).await.unwrap_err();
        assert!(!err.retryable, "{id}: {}", err.message);
    }
    assert!(helper.names().is_empty());
}

#[tokio::test]
async fn new_domains_are_routed_to_the_live_port_or_wait_for_a_deploy() {
    let (d, store, helper) = setup(true);
    let apply = job(&JobKind::ApplyRoute {
        app: AppSlug::parse("blog").unwrap(),
    });
    d.run(&apply).await.unwrap();
    assert!(helper.names().is_empty(), "nothing is live yet");

    d.run(&deploy()).await.unwrap();
    helper.ops.lock().unwrap().clear();
    let new = ["new.example.com".to_owned()];
    store.set_app_domains("blog", &new, 3).unwrap();
    let only_me = kh_store::web_protection::WebProtectionRow {
        enabled: true,
        allow_from: vec!["203.0.113.7".into()],
    };
    store.set_web_protection("blog", &only_me, 3).unwrap();
    d.run(&apply).await.unwrap();
    let ops = helper.ops.lock().unwrap();
    let [Operation::CaddyApplyRoute(route)] = ops.as_slice() else {
        panic!("expected only apply_route")
    };
    assert_eq!(route.hosts[0].as_str(), "new.example.com");
    assert_eq!(route.upstream, Upstream::Loopback { port: 20000 });
    assert!(route.protection.enabled);
    assert_eq!(route.protection.allow_from[0].to_string(), "203.0.113.7");
}

fn blog() -> AppSlug {
    AppSlug::parse("blog").unwrap()
}

#[tokio::test]
async fn stop_start_and_restart_act_on_the_live_container() {
    let (d, store, helper) = setup(true);
    let stopped = || store.app("blog").unwrap().unwrap().stopped;
    let [stop, start, restart] = [
        job(&JobKind::Stop { app: blog() }),
        job(&JobKind::Start { app: blog() }),
        job(&JobKind::Restart { app: blog() }),
    ];
    for j in [&stop, &start, &restart] {
        assert!(!d.run(j).await.unwrap_err().retryable, "nothing is live");
    }
    assert!(!stopped());
    d.run(&deploy()).await.unwrap();
    helper.ops.lock().unwrap().clear();

    d.run(&stop).await.unwrap();
    assert!(stopped());
    d.run(&start).await.unwrap();
    assert!(!stopped());
    d.run(&stop).await.unwrap();
    d.run(&restart).await.unwrap();
    assert!(!stopped(), "a restart brings a stopped app back");
    assert_eq!(
        helper.names(),
        [
            "docker.stop_app",
            "docker.start_app",
            "docker.stop_app",
            "docker.stop_app",
            "docker.start_app"
        ]
    );

    // Deploying a stopped app brings it back too.
    d.run(&stop).await.unwrap();
    d.run(&deploy()).await.unwrap();
    assert!(!stopped());
}

#[tokio::test]
async fn an_app_that_could_not_be_stopped_is_not_marked_stopped() {
    let (d, store, helper) = setup(true);
    d.run(&deploy()).await.unwrap();
    *helper.refuse.lock().unwrap() = Some("docker.stop_app");
    assert!(d.run(&job(&JobKind::Stop { app: blog() })).await.is_err());
    assert!(!store.app("blog").unwrap().unwrap().stopped);
}

#[tokio::test]
async fn an_app_that_does_not_answer_after_a_start_is_still_wanted() {
    let (mut d, store, _) = setup(true);
    d.run(&deploy()).await.unwrap();
    d.run(&job(&JobKind::Stop { app: blog() })).await.unwrap();
    d.probe = FixedProbe(false);
    let err = d
        .run(&job(&JobKind::Start { app: blog() }))
        .await
        .unwrap_err();
    assert!(err.message.contains("did not answer"));
    assert!(!store.app("blog").unwrap().unwrap().stopped);
}

fn database_job(kind: fn(AppSlug) -> JobKind) -> JobRow {
    job(&kind(AppSlug::parse("blog").unwrap()))
}

#[tokio::test]
async fn a_database_is_made_dumped_and_removed_with_the_app() {
    let (d, store, helper) = setup(true);
    let apply = database_job(|app| JobKind::ApplyDatabase { app });
    let err = d.run(&apply).await.unwrap_err();
    assert!(err.message.contains("no database"), "{}", err.message);
    store
        .put_database("blog", "postgres", 1024, 256, 1)
        .unwrap();
    *helper.not_ready.lock().unwrap() = 1;
    d.run(&apply).await.unwrap();
    assert_eq!(
        helper.names()[..5],
        [
            "docker.ensure_network",
            "volume.ensure",
            "docker.pull_image",
            "database.run",
            "database.status"
        ]
    );
    let password = {
        let ops = helper.ops.lock().unwrap();
        let Operation::VolumeEnsure(volume) = &ops[1] else {
            panic!("expected volume.ensure")
        };
        assert_eq!(volume.kind, VolumeKind::Database);
        let Operation::DatabaseRun(run) = &ops[3] else {
            panic!("expected database.run")
        };
        assert!(run.image.is_pinned());
        assert_eq!(run.memory_mib, 256);
        run.password.expose().to_owned()
    };

    // The next deploy tells the app where it is.
    helper.ops.lock().unwrap().clear();
    d.run(&deploy()).await.unwrap();
    {
        let ops = helper.ops.lock().unwrap();
        let Some(Operation::DockerRunApp(run)) = ops.iter().find(|o| o.name() == "docker.run_app")
        else {
            panic!("expected run_app")
        };
        let url = run.env.iter().find(|e| e.name.as_str() == "DATABASE_URL");
        assert!(url.unwrap().value.expose().contains(&password));
    }

    d.run(&database_job(|app| JobKind::DumpDatabase { app }))
        .await
        .unwrap();
    let row = store.database("blog").unwrap().unwrap();
    assert_eq!((row.dumped_at, row.dump_bytes), (Some(100), Some(9)));

    helper.ops.lock().unwrap().clear();
    d.run(&database_job(|app| JobKind::RemoveApp { app }))
        .await
        .unwrap();
    assert!(helper.names().contains(&"database.remove"));
    assert!(store.app("blog").unwrap().is_none());
}

#[tokio::test]
async fn a_database_that_never_answers_fails_with_its_last_words() {
    let (mut d, store, helper) = setup(true);
    d.config.database_deadline = Duration::ZERO;
    store
        .put_database("blog", "postgres", 1024, 256, 1)
        .unwrap();
    *helper.not_ready.lock().unwrap() = u32::MAX;
    let err = d
        .run(&database_job(|app| JobKind::ApplyDatabase { app }))
        .await
        .unwrap_err();
    assert!(err.message.contains("still starting"), "{}", err.message);
    assert!(!err.retryable);
    assert!(store.started_databases().unwrap().is_empty());
}

/// The value of a variable in the container that was started last.
fn started_with(helper: &FakeHelper, name: &str) -> Option<String> {
    let run = last_run(helper);
    let var = run.env.iter().find(|e| e.name.as_str() == name);
    var.map(|e| e.value.expose().to_owned())
}

#[tokio::test]
async fn a_redis_is_made_and_goes_with_the_app() {
    let (d, store, helper) = setup(true);
    let apply = database_job(|app| JobKind::ApplyCache { app });
    let err = d.run(&apply).await.unwrap_err();
    assert!(err.message.contains("no Redis"), "{}", err.message);
    store.put_cache("blog", 64, 1).unwrap();
    d.run(&apply).await.unwrap();
    assert_eq!(
        helper.names(),
        [
            "docker.ensure_network",
            "docker.pull_image",
            "cache.run",
            "cache.status"
        ]
    );
    d.run(&deploy()).await.unwrap();
    let password = started_with(&helper, "REDIS_PASSWORD").unwrap();
    let url = started_with(&helper, "REDIS_URL").unwrap();
    assert_eq!(url, format!("redis://:{password}@redis:6379/0"));
    // A restart must not lock out the app that runs.
    d.run(&apply).await.unwrap();
    d.run(&deploy()).await.unwrap();
    assert_eq!(started_with(&helper, "REDIS_PASSWORD").unwrap(), password);

    d.run(&database_job(|app| JobKind::RemoveApp { app }))
        .await
        .unwrap();
    assert!(helper.names().contains(&"cache.remove"));
    assert_eq!(store.secret("cache:blog", "password").unwrap(), None);
}

#[tokio::test]
async fn a_wordpress_site_is_built_here_and_forgets_what_set_it_up() {
    let source = r#"{"kind":"template","template":"wordpress"}"#;
    let (d, store, helper, fetcher, builds) = setup_with(true, source);
    let volume = AppVolume {
        path: "/var/www/html".into(),
        size_mib: 1024,
    };
    store.set_app_volume("blog", &volume, 1).unwrap();
    let scope = env_scope("blog");
    for name in crate::WORDPRESS_SETUP {
        let sealed = d.key.seal(&scope, name, b"typed").unwrap();
        store.put_secret(&scope, name, &sealed, 1).unwrap();
    }

    // Without its database it is not even started, but tried again.
    let err = d.run(&deploy()).await.unwrap_err();
    assert!(err.retryable && err.message.contains("database"), "{err:?}");
    assert!(helper.names().is_empty());

    store.put_database("blog", "mariadb", 1024, 256, 1).unwrap();
    d.run(&database_job(|app| JobKind::ApplyDatabase { app }))
        .await
        .unwrap();
    // A first start that fails keeps them for the next one.
    *helper.refuse.lock().unwrap() = Some("docker.run_app");
    d.run(&deploy()).await.unwrap_err();
    assert!(
        store
            .secret(&scope, "KEELHOST_ADMIN_PASSWORD")
            .unwrap()
            .is_some()
    );
    *helper.refuse.lock().unwrap() = None;
    d.run(&deploy()).await.unwrap();
    assert!(
        fetcher.requests.lock().unwrap().is_empty(),
        "nothing to clone"
    );
    assert_eq!(*helper.context_seen.lock().unwrap(), Some(true));
    assert_eq!(
        std::fs::read_dir(builds.path().join("blog"))
            .unwrap()
            .count(),
        0
    );
    let run = last_run(&helper);
    assert!(run.image.is_built());
    assert_eq!(run.volume.unwrap().as_str(), "/var/www/html");
    for (name, value) in [
        ("WORDPRESS_DB_HOST", "db:3306"),
        ("WORDPRESS_DB_USER", "app"),
        ("KEELHOST_ADMIN_PASSWORD", "typed"),
    ] {
        assert_eq!(started_with(&helper, name).as_deref(), Some(value));
    }
    let url = started_with(&helper, "DATABASE_URL").unwrap();
    assert!(url.starts_with("mysql://app:") && url.ends_with("@db:3306/app"));

    let left: Vec<_> = store.secrets(&scope).unwrap();
    let left: Vec<_> = left.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(left, ["GREETING"]);
    let live = store.live_deployment("blog").unwrap().unwrap();
    assert_eq!(live.source_commit, None);
    assert!(store.build_log("blog", live.id).unwrap().is_some());
}
