//! Restoring an app's files stops the app, and starts it again only when
//! it has files to work with.

use kh_store::backups::BackupTrigger;

use super::*;
use crate::backup::fake::{Bucket, Disk, backups};

struct Env {
    d: TestDeployer,
    store: Arc<Store>,
    helper: Arc<FakeHelper>,
    bucket: Arc<Bucket>,
    disk: Arc<Disk>,
    snapshot: String,
    _staging: tempfile::TempDir,
}

/// A deployed blog with a volume, a backup of it, and newer files.
async fn env() -> Env {
    let (mut d, store, helper) = setup(true);
    let volume = AppVolume {
        path: "/data".into(),
        size_mib: 1024,
    };
    store.set_app_volume("blog", &volume, 1).unwrap();
    let bucket = Arc::new(Bucket::default());
    let disk = Arc::new(Disk::with(&[("blog", "backed up")]));
    let staging = tempfile::tempdir().unwrap();
    let path = staging.path().join("backup-staging");
    let backups = backups(store.clone(), bucket.clone(), disk.clone(), path).await;
    let run = backups.run_now(BackupTrigger::Manual).await.unwrap();
    let rows = store.volume_backups(run).unwrap();
    disk.write("blog", "newer");
    d.backups = Some(backups);
    d.run(&deploy()).await.unwrap();
    helper.ops.lock().unwrap().clear();
    Env {
        d,
        store,
        helper,
        bucket,
        disk,
        snapshot: rows[0].snapshot_id.clone().unwrap(),
        _staging: staging,
    }
}

impl Env {
    async fn restore(&self, delete_first: bool, start_after: bool) -> Result<(), Failure> {
        let kind = JobKind::RestoreVolume {
            app: AppSlug::parse("blog").unwrap(),
            snapshot: self.snapshot.clone(),
            delete_first,
            start_after,
        };
        assert!(self.d.is_long(&job(&kind)));
        self.d.run(&job(&kind)).await
    }

    fn stopped(&self) -> bool {
        self.store.app("blog").unwrap().unwrap().stopped
    }

    fn changes(&self) -> Vec<&'static str> {
        let mut names = self.helper.names();
        names.retain(|n| !matches!(*n, "docker.app_status" | "volume.ensure"));
        names
    }
}

#[tokio::test]
async fn the_app_is_down_while_its_files_are_replaced() {
    let e = env().await;
    e.restore(false, true).await.unwrap();
    assert_eq!(e.disk.content("blog"), "backed up");
    assert_eq!(*e.disk.deleted_first.lock().unwrap(), Some(false));
    assert_eq!(e.changes(), ["docker.stop_app", "docker.start_app"]);
    assert!(!e.stopped());
    let audit = e.store.recent_audit(5).unwrap();
    assert!(audit.iter().any(|a| a.action == "volume.restored"));

    // One that was stopped stays stopped.
    e.helper.ops.lock().unwrap().clear();
    e.store.set_app_stopped("blog", true, 5).unwrap();
    e.restore(true, false).await.unwrap();
    assert!(!e.changes().contains(&"docker.start_app"));
    assert!(e.stopped());
}

#[tokio::test]
async fn an_app_that_was_never_deployed_here_gets_its_files() {
    let e = env().await;
    *e.helper.missing.lock().unwrap() = true;
    e.restore(false, true).await.unwrap();
    assert_eq!(e.disk.content("blog"), "backed up");
    assert!(e.changes().is_empty());
}

#[tokio::test]
async fn a_failed_restore_leaves_the_app_running_on_its_old_files() {
    let e = env().await;
    *e.bucket.load_fails.lock().unwrap() = true;
    let failed = e.restore(false, true).await.unwrap_err();
    assert!(!failed.retryable, "the owner decides what is next");
    assert_eq!(
        failed.message,
        "the files were not restored: restic failed: a pack is missing. The old files are still there."
    );
    assert_eq!(e.disk.content("blog"), "newer");
    assert_eq!(e.changes(), ["docker.stop_app", "docker.start_app"]);
    assert!(!e.stopped());
}

#[tokio::test]
async fn an_app_without_files_is_not_started() {
    let e = env().await;
    // Refused before anything was deleted: nothing is lost.
    *e.disk.refuses.lock().unwrap() = true;
    let failed = e.restore(true, true).await.unwrap_err();
    assert!(failed.message.ends_with("The old files are still there."));
    assert!(!e.stopped());
    *e.disk.refuses.lock().unwrap() = false;

    *e.bucket.load_fails.lock().unwrap() = true;
    let failed = e.restore(true, true).await.unwrap_err();
    assert!(failed.message.contains("the volume is empty"), "{failed:?}");
    assert_eq!(e.disk.content("blog"), "");
    assert!(e.stopped());
    assert_eq!(e.changes().last(), Some(&"docker.stop_app"));

    // The next try brings the files back, and the owner starts the app.
    *e.bucket.load_fails.lock().unwrap() = false;
    e.restore(true, false).await.unwrap();
    assert_eq!(e.disk.content("blog"), "backed up");
}

#[tokio::test]
async fn what_can_be_tried_again_changes_nothing() {
    let e = env().await;
    // The bucket cannot be reached.
    *e.bucket.offline.lock().unwrap() = true;
    assert!(e.restore(true, true).await.unwrap_err().retryable);
    *e.bucket.offline.lock().unwrap() = false;
    // Something else uses it.
    let other = e.d.backups.as_ref().unwrap().begin_restore().unwrap();
    assert!(e.restore(true, true).await.unwrap_err().retryable);
    drop(other);
    assert!(e.changes().is_empty());
    assert!(!e.stopped());

    // A snapshot that is not there will not appear.
    let gone = Env {
        snapshot: crate::backup::fake::snapshot_id(77),
        ..e
    };
    let failed = gone.restore(true, true).await.unwrap_err();
    assert!(!failed.retryable);
    assert!(failed.message.contains("no such backup of blog"));
    assert!(gone.changes().is_empty());
}

#[tokio::test]
async fn a_restore_that_was_interrupted_starts_the_app_in_the_end() {
    let e = env().await;
    // The panel stopped after this job had stopped the app.
    e.store.set_app_stopped("blog", true, 5).unwrap();
    *e.bucket.offline.lock().unwrap() = true;
    e.restore(false, true).await.unwrap_err();
    assert!(!e.stopped(), "its files are still there");
    // With the old files deleted nobody knows what the volume holds.
    e.store.set_app_stopped("blog", true, 5).unwrap();
    e.restore(true, true).await.unwrap_err();
    assert!(e.stopped());
}
