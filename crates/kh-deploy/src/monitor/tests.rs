#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Mutex;
use std::sync::atomic::{AtomicI64, Ordering};

use kh_protocol::{AppName, VolumeInfo};
use kh_store::apps::{AppLimits, NewApp};

use super::*;

/// Container stats, and volumes (`None`: the helper has no volume dir).
struct StatsHelper(
    Mutex<Vec<Wire>>,
    Mutex<Option<Vec<VolumeInfo>>>,
    /// Whether databases are ready.
    Mutex<bool>,
);

impl Helper for StatsHelper {
    async fn call(&self, op: Operation) -> Result<OkDetail, HelperError> {
        match op {
            Operation::DockerStats => Ok(OkDetail::ContainerStats {
                containers: self.0.lock().unwrap().clone(),
                truncated: false,
            }),
            Operation::VolumeList => match self.1.lock().unwrap().clone() {
                Some(volumes) => Ok(OkDetail::Volumes {
                    volumes,
                    truncated: false,
                }),
                None => Err(HelperError::Refused {
                    op: "volume.list",
                    code: ErrorCode::Conflict,
                    message: "volumes are not set up".into(),
                }),
            },
            Operation::DatabaseStatus(_) | Operation::CacheStatus(_) => {
                Ok(OkDetail::DatabaseStatus {
                    state: ContainerState::Exited,
                    ready: *self.2.lock().unwrap(),
                    oom_killed: false,
                    lines: vec![],
                })
            }
            other => panic!("the monitor only reads, not {other:?}"),
        }
    }
}

#[derive(Default)]
struct Recorder(Mutex<Vec<(String, bool)>>);

impl Notifier for Recorder {
    async fn notify(&self, s: &Signal, _: i64) {
        self.0.lock().unwrap().push((s.key.clone(), s.firing));
    }
}

fn wire(cpu_ns: u64, restarts: u32, oom: bool) -> Wire {
    Wire {
        app: AppName::parse("blog").unwrap(),
        deployment: 1,
        state: ContainerState::Running,
        restart_count: restarts,
        oom_killed: oom,
        cpu_ns,
        mem_bytes: 64 << 20,
        mem_limit_bytes: 256 << 20,
        net_rx_bytes: 1,
        net_tx_bytes: 2,
        blk_read_bytes: 3,
        blk_write_bytes: 4,
        pids: 5,
    }
}

struct Setup {
    monitor: Monitor<StatsHelper, Recorder>,
    store: Arc<Store>,
    metrics: Arc<MetricsDb>,
    helper: Arc<StatsHelper>,
    notes: Arc<Recorder>,
    now: Arc<AtomicI64>,
    _proc: tempfile::TempDir,
}

fn setup(disk_full: bool) -> Setup {
    let store = Arc::new(Store::open_in_memory().unwrap());
    store
        .create_app(
            &NewApp {
                slug: "blog",
                source_json: r#"{"kind":"oci_image","reference":"nginx:1.27"}"#,
                internal_port: 8080,
                limits: AppLimits::default(),
                domains: &["blog.example.com".to_owned()],
                volume: None,
            },
            1,
        )
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir(root.join("net")).unwrap();
    std::fs::write(root.join("stat"), "cpu  10 0 10 80 0 0 0 0 0 0\n").unwrap();
    let avail = if disk_full { 50 } else { 900 };
    std::fs::write(
        root.join("meminfo"),
        format!("MemTotal: 1000 kB\nMemAvailable: {avail} kB\n"),
    )
    .unwrap();
    std::fs::write(root.join("loadavg"), "0.1 0.1 0.1 1/1 1\n").unwrap();
    std::fs::write(root.join("net/dev"), "a\nb\n").unwrap();
    let metrics = Arc::new(MetricsDb::open_in_memory().unwrap());
    let helper = Arc::new(StatsHelper(
        Mutex::new(vec![wire(0, 0, false)]),
        Mutex::new(None),
        Mutex::new(true),
    ));
    let notes = Arc::new(Recorder::default());
    let now = Arc::new(AtomicI64::new(1000));
    let clock_now = now.clone();
    let mut config = MonitorConfig::default();
    config.thresholds.mem_for_secs = 0;
    let monitor = Monitor::new(
        store.clone(),
        metrics.clone(),
        helper.clone(),
        notes.clone(),
        Arc::new(move || clock_now.load(Ordering::SeqCst)),
        config,
        HostCollector::new(root, root),
    )
    .unwrap();
    Setup {
        monitor,
        store,
        metrics,
        helper,
        notes,
        now,
        _proc: dir,
    }
}

#[tokio::test]
async fn host_samples_are_stored_and_alert_once() {
    let mut s = setup(true);
    s.monitor.host_tick().await.unwrap();
    s.now.store(1005, Ordering::SeqCst);
    s.monitor.host_tick().await.unwrap();
    assert_eq!(s.metrics.host_series(0, 1).unwrap().len(), 2);
    assert_eq!(
        *s.notes.0.lock().unwrap(),
        [("memory_high".to_owned(), true)]
    );
    let open = s.store.alerts(true, 10).unwrap();
    assert_eq!(open.len(), 1);
    assert_eq!(open[0].subject, "host");
    assert_eq!(s.store.open_alert_keys().unwrap(), ["memory_high"]);
}

#[tokio::test]
async fn container_stats_feed_rates_and_oom_alerts() {
    let mut s = setup(false);
    s.monitor.containers_tick().await.unwrap();
    s.now.store(1010, Ordering::SeqCst);
    *s.helper.0.lock().unwrap() = vec![wire(2_000_000_000, 0, true)];
    s.monitor.containers_tick().await.unwrap();
    let (at, latest) = s.metrics.latest_containers().unwrap().unwrap();
    assert_eq!(at, 1010);
    assert!((latest[0].cpu_pct - 20.0).abs() < 1e-9);
    assert_eq!(latest[0].state, "running");
    assert_eq!(
        *s.notes.0.lock().unwrap(),
        [("oom_killed:blog".to_owned(), true)]
    );
    // The app is deleted: its alert resolves.
    s.store.delete_app("blog").unwrap();
    *s.helper.0.lock().unwrap() = vec![];
    s.monitor.containers_tick().await.unwrap();
    assert_eq!(
        s.notes.0.lock().unwrap().last().unwrap(),
        &("oom_killed:blog".to_owned(), false)
    );
    assert!(s.store.open_alert_keys().unwrap().is_empty());
}

#[tokio::test]
async fn probes_mark_an_app_down_after_three_failures() {
    let mut s = setup(false);
    // A port with nothing listening.
    let port = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let id = s.store.create_deployment("blog", 1).unwrap();
    let run = kh_store::apps::Placement {
        image: "nginx",
        digest: "sha256:1",
        container_port: 8080,
    };
    s.store.assign_port(id, &run, &(port..=port)).unwrap();
    s.store.promote_deployment("blog", id, 2).unwrap();
    for _ in 0..3 {
        s.monitor.probes_tick().await.unwrap();
    }
    assert_eq!(
        *s.notes.0.lock().unwrap(),
        [("app_down:blog".to_owned(), true)]
    );
    let (_, probes) = s.metrics.latest_probes().unwrap().unwrap();
    assert!(!probes[0].ok);
    assert!(probes[0].error.as_deref().unwrap().starts_with("connect"));

    // Something answers now.
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port))
        .await
        .unwrap();
    tokio::spawn(async move {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        while let Ok((mut c, _)) = listener.accept().await {
            let mut buf = [0u8; 256];
            let _ = c.read(&mut buf).await;
            let _ = c.write_all(b"HTTP/1.0 200 OK\r\n\r\n").await;
        }
    });
    s.monitor.probes_tick().await.unwrap();
    assert_eq!(
        s.notes.0.lock().unwrap().last().unwrap(),
        &("app_down:blog".to_owned(), false)
    );
    let (_, probes) = s.metrics.latest_probes().unwrap().unwrap();
    assert_eq!(probes[0].status, Some(200));
}

#[tokio::test]
async fn prune_keeps_the_retention_window() {
    let mut s = setup(false);
    s.monitor.host_tick().await.unwrap();
    s.now.store(1000 + 8 * 24 * 3600, Ordering::SeqCst);
    s.monitor.host_tick().await.unwrap();
    assert_eq!(s.monitor.prune().unwrap(), 1);
    assert_eq!(s.metrics.host_series(0, 1).unwrap().len(), 1);
}

fn volume(used: Option<u64>) -> VolumeInfo {
    VolumeInfo {
        kind: VolumeKind::App,
        app: AppName::parse("blog").unwrap(),
        size_bytes: 1 << 30,
        mounted: used.is_some(),
        used_bytes: used,
        avail_bytes: used.map(|u| (1 << 30) - u),
    }
}

#[tokio::test]
async fn volume_usage_is_stored_and_a_full_volume_alerts() {
    let mut s = setup(false);
    // No volume dir on the helper: nothing stored, no error.
    s.monitor.volumes_tick().await.unwrap();
    assert!(s.metrics.latest_volumes().unwrap().is_none());

    *s.helper.1.lock().unwrap() = Some(vec![volume(Some(1 << 29))]);
    s.monitor.volumes_tick().await.unwrap();
    let (_, latest) = s.metrics.latest_volumes().unwrap().unwrap();
    assert_eq!(latest[0].used_bytes, Some(1 << 29));
    assert!(s.notes.0.lock().unwrap().is_empty());

    s.now.store(1060, Ordering::SeqCst);
    *s.helper.1.lock().unwrap() = Some(vec![volume(Some((1 << 30) - (1 << 20)))]);
    s.monitor.volumes_tick().await.unwrap();
    assert_eq!(
        *s.notes.0.lock().unwrap(),
        [("volume_full:blog".to_owned(), true)]
    );
}

#[tokio::test]
async fn a_stopped_app_raises_no_alert_and_resolves_the_open_one() {
    let mut s = setup(false);
    // Nothing listens on port 1.
    let id = s.store.create_deployment("blog", 1).unwrap();
    let run = kh_store::apps::Placement {
        image: "nginx",
        digest: "sha256:1",
        container_port: 8080,
    };
    s.store.assign_port(id, &run, &(1..=1)).unwrap();
    s.store.promote_deployment("blog", id, 2).unwrap();
    for _ in 0..3 {
        s.monitor.probes_tick().await.unwrap();
    }
    s.store.set_app_stopped("blog", true, 3).unwrap();
    *s.helper.0.lock().unwrap() = vec![wire(0, 0, true)];
    for _ in 0..4 {
        s.monitor.probes_tick().await.unwrap();
        s.monitor.containers_tick().await.unwrap();
    }
    assert_eq!(
        *s.notes.0.lock().unwrap(),
        [
            ("app_down:blog".to_owned(), true),
            ("app_down:blog".to_owned(), false)
        ]
    );
}

#[tokio::test]
async fn a_database_that_is_down_alerts_until_it_is_back_or_gone() {
    let mut s = setup(false);
    s.store
        .put_database("blog", "postgres", 1024, 256, 1)
        .unwrap();
    let count = |s: &Setup| s.notes.0.lock().unwrap().len();
    *s.helper.2.lock().unwrap() = false;
    for _ in 0..5 {
        s.monitor.databases_tick().await.unwrap();
    }
    assert_eq!(count(&s), 0, "it was never started");
    s.store.set_database_started("blog", 1).unwrap();
    let job = s.store.enqueue_job("{}", Some("blog"), 1).unwrap();
    for _ in 0..5 {
        s.monitor.databases_tick().await.unwrap();
    }
    assert_eq!(count(&s), 0, "a job may be replacing it");
    s.store.claim_job(1).unwrap();
    s.store.finish_job(job, "succeeded", None, 1).unwrap();
    for _ in 0..5 {
        s.monitor.databases_tick().await.unwrap();
    }
    let key = "database_down:blog".to_owned();
    assert_eq!(*s.notes.0.lock().unwrap(), [(key.clone(), true)]);
    s.store.delete_database("blog").unwrap();
    s.monitor.databases_tick().await.unwrap();
    assert_eq!(s.notes.0.lock().unwrap()[1], (key, false));
}

#[tokio::test]
async fn a_redis_that_is_down_has_an_alert_of_its_own() {
    let mut s = setup(false);
    s.store.put_cache("blog", 64, 1).unwrap();
    s.store.set_cache_started("blog", 1).unwrap();
    *s.helper.2.lock().unwrap() = false;
    for _ in 0..5 {
        s.monitor.databases_tick().await.unwrap();
    }
    s.store.delete_cache("blog").unwrap();
    s.monitor.databases_tick().await.unwrap();
    let key = "cache_down:blog".to_owned();
    assert_eq!(
        *s.notes.0.lock().unwrap(),
        [(key.clone(), true), (key, false)]
    );
}
