#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Mutex;

use kh_core::JobKind;
use kh_protocol::{ErrorCode, ImageDigest, RouteChange};
use kh_store::apps::{AppLimits, AppVolume, NewApp};

use super::*;
use crate::NoDns;
use crate::source::Fetched;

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
                code: ErrorCode::InvariantViolation,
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
                OkDetail::ImageBuilt {
                    image: ImageRef::built(&b.app, &ImageDigest::parse(BUILT).unwrap()),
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
            Operation::DockerRemoveAppContainer(_) => OkDetail::AppRemoved { existed: true },
            Operation::VolumeEnsure(v) => OkDetail::VolumeReady {
                created: true,
                size_bytes: u64::from(v.size_mib) << 20,
            },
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
        let dockerfile = match &req.kind {
            ContextKind::Dockerfile(p) => p.clone(),
            ContextKind::StaticSite => crate::source::STATIC_DOCKERFILE.to_owned(),
        };
        Ok(Fetched {
            commit: "0123456789abcdef0123456789abcdef01234567".into(),
            dockerfile,
            packed: crate::source::Packed {
                files: 3,
                bytes: 100,
                skipped_links: 1,
            },
        })
    }
}

type TestDeployer = Deployer<FakeHelper, NoDns, FixedProbe, Arc<FakeFetcher>>;

impl Fetcher for Arc<FakeFetcher> {
    async fn fetch(&self, req: FetchRequest) -> Result<Fetched, FetchError> {
        self.as_ref().fetch(req).await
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
        ["caddy.remove_route", "docker.remove_app_container"]
    );
    assert!(store.app("blog").unwrap().is_none());
    assert!(store.secrets(&env_scope("blog")).unwrap().is_empty());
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
