//! Growing and deleting volumes, and what a deploy cleans up.

use super::*;
use crate::images::KEEP_VERSIONS;

fn slug() -> AppSlug {
    AppSlug::parse("blog").unwrap()
}

fn grow(database: bool, size_mib: u32) -> JobRow {
    job(&JobKind::GrowVolume {
        app: slug(),
        database,
        size_mib,
    })
}

fn destroy(database: bool) -> JobRow {
    job(&JobKind::DestroyVolume {
        app: slug(),
        database,
    })
}

fn with_volume(store: &Store) {
    let volume = AppVolume {
        path: "/data".into(),
        size_mib: 512,
    };
    store.set_app_volume("blog", &volume, 1).unwrap();
}

fn size(store: &Store) -> u32 {
    store.app("blog").unwrap().unwrap().volume.unwrap().size_mib
}

#[tokio::test]
async fn a_volume_grows_without_touching_the_app() {
    let (d, store, helper) = setup(true);
    with_volume(&store);
    d.run(&grow(false, 2048)).await.unwrap();
    assert_eq!(helper.names(), ["volume.grow"]);
    assert_eq!(size(&store), 2048);
    // The monitor was told.
    tokio::time::timeout(Duration::from_secs(1), d.volumes_changed.notified())
        .await
        .unwrap();

    store
        .put_database("blog", "postgres", 1024, 256, 1)
        .unwrap();
    d.run(&grow(true, 4096)).await.unwrap();
    assert_eq!(store.database("blog").unwrap().unwrap().size_mib, 4096);
    assert_eq!(size(&store), 2048);
}

#[tokio::test]
async fn a_refused_growth_leaves_the_size_as_it_was() {
    let (d, store, helper) = setup(true);
    with_volume(&store);
    *helper.refuse.lock().unwrap() = Some("volume.grow");
    *helper.refuse_code.lock().unwrap() = Some(ErrorCode::Conflict);
    let err = d.run(&grow(false, 2048)).await.unwrap_err();
    assert!(!err.retryable);
    assert_eq!(size(&store), 512);
    // The service that mounts was not ready: the space may be taken
    // already, so trying again is right.
    *helper.refuse_code.lock().unwrap() = Some(ErrorCode::Upstream);
    assert!(d.run(&grow(false, 2048)).await.unwrap_err().retryable);
    // Not made yet: the next deploy makes it that large.
    *helper.refuse_code.lock().unwrap() = Some(ErrorCode::NotFound);
    d.run(&grow(false, 2048)).await.unwrap();
    assert_eq!(size(&store), 2048);
}

#[tokio::test]
async fn a_deploy_learns_the_size_that_is_really_there() {
    let (d, store, helper) = setup(true);
    with_volume(&store);
    *helper.volume_mib.lock().unwrap() = Some(1024);
    d.run(&deploy()).await.unwrap();
    assert_eq!(size(&store), 1024);
}

#[tokio::test]
async fn only_a_volume_nothing_wants_is_deleted() {
    let (d, store, helper) = setup(true);
    with_volume(&store);
    store
        .put_database("blog", "postgres", 1024, 256, 1)
        .unwrap();
    for database in [false, true] {
        let err = d.run(&destroy(database)).await.unwrap_err();
        assert!(err.message.contains("in use again"), "{}", err.message);
    }
    assert!(helper.names().is_empty(), "the helper was not even asked");

    // Taken off the app: its database keeps its own.
    store.detach_volume("blog", 2).unwrap();
    d.run(&destroy(false)).await.unwrap();
    d.run(&destroy(true)).await.unwrap_err();
    store.delete_app("blog").unwrap();
    d.run(&destroy(true)).await.unwrap();
    let ops = helper.ops.lock().unwrap();
    let kinds: Vec<_> = ops
        .iter()
        .map(|op| match op {
            Operation::VolumeDestroy(v) => (v.app.as_str(), v.kind),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(
        kinds,
        [("blog", VolumeKind::App), ("blog", VolumeKind::Database)]
    );
    let log = store
        .audit_page(None, Some("volume.destroyed"), 10)
        .unwrap();
    assert_eq!(log.len(), 2);
}

const GIT: &str = r#"{"kind":"git_dockerfile","url":"https://git.example.com/a/b","branch":"main","dockerfile":"Dockerfile"}"#;

fn cleanups(helper: &FakeHelper) -> Vec<kh_protocol::CleanImages> {
    let ops = helper.ops.lock().unwrap();
    ops.iter()
        .filter_map(|op| match op {
            Operation::DockerCleanImages(c) => Some(c.clone()),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn each_deploy_gives_up_the_oldest_version() {
    let (d, store, helper, _, _dir) = setup_with(true, GIT);
    store.set_setting(KEEP_VERSIONS, "2").unwrap();
    *helper.builds.lock().unwrap() = Some(0);
    for _ in 0..3 {
        d.run(&deploy()).await.unwrap();
    }
    assert!(cleanups(&helper).is_empty(), "nothing is old yet");
    d.run(&deploy()).await.unwrap();
    let asked = cleanups(&helper);
    assert_eq!(asked.len(), 1);
    let keep: Vec<_> = asked[0].keep.iter().map(ImageDigest::as_str).collect();
    let want: Vec<_> = (2..=4).map(|n| format!("sha256:{n:064x}")).collect();
    assert_eq!(keep, want);
    let rows = store.deployments("blog", 10).unwrap();
    let ready: Vec<_> = rows.iter().map(|r| r.can_roll_back()).collect();
    assert_eq!(ready, [false, true, true, false], "live, two to go back to");
    let to = kh_core::DeploymentId(u64::try_from(rows[3].id).unwrap());
    let back = job(&JobKind::Rollback { app: slug(), to });
    assert!(!d.run(&back).await.unwrap_err().retryable);
}

#[tokio::test]
async fn a_cleanup_that_fails_does_not_fail_the_deploy() {
    let (d, store, helper, _, _dir) = setup_with(true, GIT);
    store.set_setting(KEEP_VERSIONS, "1").unwrap();
    *helper.builds.lock().unwrap() = Some(0);
    *helper.refuse.lock().unwrap() = Some("docker.clean_images");
    for _ in 0..3 {
        d.run(&deploy()).await.unwrap();
    }
    // By hand it says so.
    d.run(&job(&JobKind::CleanImages)).await.unwrap_err();
    *helper.refuse.lock().unwrap() = None;
    d.run(&job(&JobKind::CleanImages)).await.unwrap();
}

#[tokio::test]
async fn deleting_an_app_lets_go_of_its_images() {
    let (d, _, helper) = setup(true);
    d.run(&deploy()).await.unwrap();
    d.run(&job(&JobKind::RemoveApp { app: slug() }))
        .await
        .unwrap();
    let asked = cleanups(&helper);
    assert_eq!(asked.len(), 1);
    assert!(asked[0].keep.is_empty());
    let image = asked[0].drop[0].as_str();
    assert_eq!(image, format!("nginxinc/nginx-unprivileged@{DIGEST}"));
}
