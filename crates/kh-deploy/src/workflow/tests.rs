#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Mutex;

use kh_core::JobKind;
use kh_protocol::{ErrorCode, ImageDigest, RouteChange};
use kh_store::apps::{AppLimits, NewApp};

use super::*;
use crate::NoDns;

const DIGEST: &str = "sha256:1111111111111111111111111111111111111111111111111111111111111111";

#[derive(Default)]
struct FakeHelper {
    ops: Mutex<Vec<Operation>>,
    refuse: Mutex<Option<&'static str>>,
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

type TestDeployer = Deployer<FakeHelper, NoDns, FixedProbe>;

fn setup(healthy: bool) -> (TestDeployer, Arc<Store>, Arc<FakeHelper>) {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let key = Arc::new(MasterKey::generate().unwrap());
    store
        .create_app(
            &NewApp {
                slug: "blog",
                source_json: r#"{"kind":"oci_image","reference":"nginxinc/nginx-unprivileged:alpine"}"#,
                internal_port: 8080,
                limits: AppLimits::default(),
                domains: &["blog.example.com".to_owned()],
            },
            1,
        )
        .unwrap();
    let sealed = key.seal(&env_scope("blog"), "GREETING", b"hello").unwrap();
    store
        .put_secret(&env_scope("blog"), "GREETING", &sealed, 1)
        .unwrap();
    let helper = Arc::new(FakeHelper::default());
    let d = Deployer {
        store: store.clone(),
        key,
        helper: helper.clone(),
        dns: NoDns,
        probe: FixedProbe(healthy),
        config: DeployerConfig::default(),
        clock: Arc::new(|| 100),
    };
    (d, store, helper)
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
            "docker.pull_image",
            "docker.ensure_network",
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
