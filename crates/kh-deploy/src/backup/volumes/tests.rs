#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use kh_store::Store;
use kh_store::backups::BackupTrigger;

use super::super::fake::{Bucket, Disk, backups, snapshot_id};
use super::*;

struct Env {
    store: Arc<Store>,
    bucket: Arc<Bucket>,
    disk: Arc<Disk>,
    backups: Arc<Backups>,
    _staging: tempfile::TempDir,
}

async fn env(volumes: &[(&str, &str)]) -> Env {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let bucket = Arc::new(Bucket::default());
    let disk = Arc::new(Disk::with(volumes));
    let staging = tempfile::tempdir().unwrap();
    let path = staging.path().join("backup-staging");
    let backups = backups(store.clone(), bucket.clone(), disk.clone(), path).await;
    Env {
        store,
        bucket,
        disk,
        backups,
        _staging: staging,
    }
}

impl Env {
    async fn run(&self) -> Vec<VolumeBackup> {
        self.bucket.calls.lock().unwrap().clear();
        let id = self.backups.run_now(BackupTrigger::Manual).await.unwrap();
        let run = self.store.last_backup_run().unwrap().unwrap();
        assert_eq!((run.id, run.state.as_str()), (id, "succeeded"));
        self.store.volume_backups(id).unwrap()
    }

    fn alert(&self) -> Option<String> {
        let open = self.store.alerts(true, 10).unwrap();
        open.first().map(|a| a.message.clone())
    }

    fn calls(&self) -> Vec<String> {
        self.bucket.calls.lock().unwrap().clone()
    }
}

fn app(name: &str) -> AppName {
    AppName::parse(name).unwrap()
}

#[tokio::test]
async fn a_backup_holds_every_volume() {
    let e = env(&[("blog", "photos"), ("shop", "orders")]).await;
    let rows = e.run().await;
    // The panel first: without it the rest is hard to use.
    assert_eq!(
        e.calls(),
        ["unlock", "backup", "save blog", "save shop", "forget"]
    );
    assert_eq!(
        rows[0],
        VolumeBackup {
            app: "blog".into(),
            snapshot_id: Some(snapshot_id(2)),
            files: 1,
            bytes: 6,
            bytes_added: 6,
            consistent: true,
            note: None,
        }
    );
    assert_eq!(rows[1].snapshot_id, Some(snapshot_id(3)));
    assert_eq!(e.alert(), None);
    let stored = e.bucket.stored.lock().unwrap();
    assert_eq!(stored[&snapshot_id(3)], ("shop".into(), b"orders".to_vec()));
}

#[tokio::test]
async fn one_bad_volume_costs_only_itself_and_alerts() {
    let e = env(&[("blog", "photos"), ("shop", "orders"), ("wiki", "pages")]).await;
    for (what, expected) in [
        (
            0,
            "no files of blog: the helper refused volume.export: the disk is broken",
        ),
        (1, "no files of blog: restic failed: bucket is full"),
        (2, "no files of blog: its volume is not mounted"),
    ] {
        *e.disk.export_fails.lock().unwrap() = (what == 0).then_some("blog");
        *e.bucket.save_fails.lock().unwrap() = (what == 1).then_some("blog");
        *e.disk.unmounted.lock().unwrap() = if what == 2 { vec!["blog"] } else { vec![] };
        let rows = e.run().await;
        let saved: Vec<_> = rows.iter().map(|r| r.snapshot_id.is_some()).collect();
        assert_eq!(saved, [false, true, true], "{expected}");
        let alert = e.alert().unwrap();
        assert_eq!(
            alert,
            format!("The last backup is not complete: {expected}")
        );
        // An open alert keeps its first message.
        e.store.resolve_alert("backup", "seen", 1).unwrap();
        // A killed restic may have left its lock.
        let calls = e.calls();
        assert_eq!(calls[calls.len() - 2..], ["unlock", "forget"]);
        let stored = e.bucket.stored.lock().unwrap();
        assert!(stored.values().all(|(app, _)| app != "blog"));
    }
    *e.disk.unmounted.lock().unwrap() = vec![];
    assert!(e.run().await.iter().all(|r| r.note.is_none()));
    assert_eq!(e.alert(), None);
}

#[tokio::test]
async fn files_that_were_left_out_are_named() {
    let e = env(&[("blog", "photos")]).await;
    {
        let mut left_out = e.disk.left_out.lock().unwrap();
        for i in 0..7 {
            left_out.add(format!("f{i}").as_bytes(), "cannot be read");
        }
    }
    let rows = e.run().await;
    assert!(rows[0].snapshot_id.is_some());
    let note = rows[0].note.as_ref().unwrap();
    assert!(
        note.starts_with("left out 7: f0: cannot be read, "),
        "{note}"
    );
    assert!(note.ends_with(" and 2 more"), "{note}");
    assert!(e.alert().unwrap().contains("files of blog: left out 7"));
}

#[tokio::test]
async fn a_restore_puts_the_files_of_that_backup_back() {
    let e = env(&[("blog", "first")]).await;
    let first = e.run().await[0].snapshot_id.clone().unwrap();
    e.disk.write("blog", "second");
    let second = e.run().await[0].snapshot_id.clone().unwrap();
    let list = e.backups.volume_snapshots().await.unwrap();
    let ids: Vec<_> = list.iter().map(|s| s.id.clone()).collect();
    assert_eq!(ids, [second, first.clone()], "newest first");
    assert_eq!(list[0].volume_app(), Some(app("blog")));

    let restore = e.backups.begin_restore().unwrap();
    restore.check(&app("blog"), &first).await.unwrap();
    // No backup meanwhile, and it is not mistaken for one.
    assert_eq!(e.backups.activity(), Some(Activity::Restore));
    let busy = e.backups.start(BackupTrigger::Manual).unwrap_err();
    assert_eq!(busy.to_string(), "a volume is being restored");
    let done = restore.run(&app("blog"), &first, false).await.unwrap();
    assert_eq!((done.files, done.bytes), (1, 5));
    assert_eq!(e.disk.content("blog"), "first");
    drop(restore);
    assert_eq!(e.backups.activity(), None);
}

#[tokio::test]
async fn a_restore_needs_a_backup_of_that_app() {
    let e = env(&[("blog", "photos"), ("shop", "orders")]).await;
    let rows = e.run().await;
    let blog = rows[0].snapshot_id.clone().unwrap();
    let restore = e.backups.begin_restore().unwrap();
    // The panel's own snapshot, another app's, and one that is no id.
    for (name, id) in [
        ("blog", snapshot_id(1)),
        ("shop", blog.clone()),
        ("blog", "latest".into()),
        ("blog", blog[..12].to_owned()),
    ] {
        let refused = restore.check(&app(name), &id).await.unwrap_err();
        assert!(matches!(refused, BackupError::Invalid(_)), "{name} {id}");
    }
}

#[tokio::test]
async fn a_failed_restore_says_whether_it_had_begun() {
    let e = env(&[("blog", "photos")]).await;
    let id = e.run().await[0].snapshot_id.clone().unwrap();
    let restore = e.backups.begin_restore().unwrap();
    let blog = app("blog");

    *e.disk.refuses.lock().unwrap() = true;
    let failed = restore.run(&blog, &id, true).await.unwrap_err();
    assert!(!failed.begun);
    assert!(failed.error.to_string().contains("a task uses the volume"));
    *e.disk.refuses.lock().unwrap() = false;

    *e.bucket.load_fails.lock().unwrap() = true;
    let failed = restore.run(&blog, &id, false).await.unwrap_err();
    assert!(failed.begun);
    assert_eq!(failed.error.to_string(), "restic failed: a pack is missing");
    assert_eq!(e.disk.content("blog"), "photos");
}

#[test]
fn only_archives_of_apps_count_as_volume_snapshots() {
    let snapshot = |paths: &[&str]| Snapshot {
        id: snapshot_id(1),
        time: String::new(),
        paths: paths.iter().map(|p| (*p).to_owned()).collect(),
    };
    assert_eq!(snapshot(&["/blog.tar"]).volume_app(), Some(app("blog")));
    for paths in [
        &["/var/lib/keelhost/backup-staging/panel"][..],
        &["/../etc.tar"],
        &["/Blog.tar"],
        &["/--target.tar"],
        &["blog.tar"],
        &["/a.tar", "/b.tar"],
        &[],
    ] {
        assert_eq!(snapshot(paths).volume_app(), None, "{paths:?}");
    }
}
