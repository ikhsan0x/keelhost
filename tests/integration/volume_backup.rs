//! App files from a volume into a backup and back (ADR-0023): the panel's
//! own code against a real helper on its socket. Only the bucket is fake,
//! except in the last test, which needs restic and an S3 server and is
//! ignored by default. `crates/kh-deploy/tests/restic_s3.rs` says what it
//! reads from the environment.

// Test-only crate: panicking on unexpected values is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use keelhost_tests::VolumeEnv;
use kh_core::backup::{BackupTarget, TargetFields};
use kh_deploy::HelperClient;
use kh_deploy::backup::restic::{Restic, ResticConfig};
use kh_deploy::backup::{BackupError, Backups, BoxFuture, Repo, ResticCommand, ResticRunner};
use kh_deploy::volumes::Piece;
use kh_protocol::AppName;
use kh_secrets::MasterKey;
use kh_store::Store;
use kh_store::backups::{BackupTrigger, VolumeBackup};
use serde_json::json;
use tokio::sync::mpsc::{Receiver, Sender};

#[derive(Default)]
struct Bucket {
    stored: Mutex<BTreeMap<String, (String, Vec<u8>)>>,
    /// Bytes after which the connection to the bucket is lost.
    breaks_after: Mutex<Option<usize>>,
}

impl Bucket {
    fn store(&self, app: &str, data: Vec<u8>) -> String {
        let mut all = self.stored.lock().unwrap();
        let id = format!("{:064x}", all.len() + 1);
        all.insert(id.clone(), (app.to_owned(), data));
        json!({"message_type": "summary", "snapshot_id": id}).to_string()
    }

    fn broken(&self, at: usize) -> bool {
        self.breaks_after
            .lock()
            .unwrap()
            .is_some_and(|max| at > max)
    }
}

fn lost() -> BackupError {
    BackupError::Restic("connection lost".into())
}

impl ResticRunner for Bucket {
    fn run<'a>(
        &'a self,
        _: &'a Repo,
        cmd: &'a ResticCommand,
    ) -> BoxFuture<'a, Result<String, BackupError>> {
        Box::pin(async move {
            Ok(match cmd {
                ResticCommand::Backup { .. } => self.store("", Vec::new()),
                _ => String::new(),
            })
        })
    }

    fn feed<'a>(
        &'a self,
        _: &'a Repo,
        cmd: &'a ResticCommand,
        mut input: Receiver<Piece>,
    ) -> BoxFuture<'a, Result<String, BackupError>> {
        Box::pin(async move {
            let ResticCommand::SaveVolume { app } = cmd else {
                panic!("{cmd:?}")
            };
            let mut data = Vec::new();
            while let Some(piece) = input.recv().await {
                match piece {
                    Piece::Data(d) => data.extend(d),
                    Piece::End => return Ok(self.store(app.as_str(), data)),
                }
                if self.broken(data.len()) {
                    return Err(lost());
                }
            }
            Err(BackupError::Interrupted)
        })
    }

    fn pour<'a>(
        &'a self,
        _: &'a Repo,
        cmd: &'a ResticCommand,
        out: Sender<Piece>,
    ) -> BoxFuture<'a, Result<(), BackupError>> {
        Box::pin(async move {
            let ResticCommand::LoadVolume { snapshot, .. } = cmd else {
                panic!("{cmd:?}")
            };
            let data = self.stored.lock().unwrap()[snapshot].1.clone();
            // Pieces of any size, also larger than one chunk.
            for (i, piece) in data.chunks(100_000).enumerate() {
                if self.broken(i * 100_000) {
                    return Err(lost());
                }
                let sent = out.send(Piece::Data(piece.to_vec())).await;
                sent.map_err(|_| BackupError::Interrupted)?;
            }
            let sent = out.send(Piece::End).await;
            sent.map_err(|_| BackupError::Interrupted)
        })
    }
}

struct Env {
    v: VolumeEnv,
    /// Not used by the test with real restic.
    bucket: Arc<Bucket>,
    store: Arc<Store>,
    backups: Arc<Backups>,
}

fn target(endpoint: &str, bucket: &str, prefix: Option<String>, key: &str) -> BackupTarget {
    BackupTarget::new(TargetFields {
        endpoint: endpoint.into(),
        bucket: bucket.into(),
        prefix,
        region: None,
        access_key_id: key.into(),
    })
    .unwrap()
}

async fn env() -> Env {
    let v = VolumeEnv::start();
    let bucket = Arc::new(Bucket::default());
    let target = target("https://s3.example.com", "kh-backups", None, "AKIAEXAMPLE");
    env_with(v, bucket.clone(), bucket, target, "s3cr3t").await
}

async fn env_with(
    v: VolumeEnv,
    bucket: Arc<Bucket>,
    runner: Arc<dyn ResticRunner>,
    target: BackupTarget,
    secret: &str,
) -> Env {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let backups = Backups::new(
        store.clone(),
        Arc::new(MasterKey::generate().unwrap()),
        runner,
        v.root.join("backup-staging"),
        Arc::new(|| 1000),
    );
    let done = backups.configure(target, secret, "correct horse battery staple");
    done.await.unwrap();
    let client = HelperClient::new(v.h.helper_socket.clone(), Duration::from_secs(5));
    backups.include_volumes(Arc::new(client));
    Env {
        v,
        bucket,
        store,
        backups,
    }
}

impl Env {
    async fn back_up(&self) -> Vec<VolumeBackup> {
        let run = self.backups.run_now(BackupTrigger::Manual).await.unwrap();
        self.store.volume_backups(run).unwrap()
    }

    async fn restore(&self, id: &str, delete_first: bool) -> Result<(), (String, bool)> {
        let blog = AppName::parse("blog").unwrap();
        let restore = self.backups.begin_restore().unwrap();
        let done = restore.run(&blog, id, delete_first).await;
        done.map(|_| ()).map_err(|f| (f.error.to_string(), f.begun))
    }

    fn run_app(&self) {
        let labels =
            json!({"keelhost.managed": "true", "keelhost.app": "blog", "keelhost.deployment": "1"});
        let docker = &self.v.h.docker;
        docker.add_labelled_container("kh-app-blog-d1", labels);
    }
}

fn text(path: impl AsRef<Path>) -> String {
    std::fs::read_to_string(path).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn what_an_app_kept_comes_back_from_a_backup() {
    let e = env().await;
    let data = e.v.mounted("blog", 1);
    let other = e.v.mounted("shop", 2);
    let photo: Vec<u8> = (0..3_000_000u32).map(|i| (i % 253) as u8).collect();
    std::fs::create_dir_all(data.join("uploads/2026")).unwrap();
    std::fs::write(data.join("uploads/2026/photo.jpg"), &photo).unwrap();
    std::fs::write(data.join("app.db"), "rows").unwrap();
    let private = std::fs::Permissions::from_mode(0o600);
    std::fs::set_permissions(data.join("app.db"), private).unwrap();
    symlink("uploads/2026/photo.jpg", data.join("cover")).unwrap();
    std::fs::write(other.join("order"), "1").unwrap();
    e.run_app();

    let rows = e.back_up().await;
    let seen: Vec<_> = rows
        .iter()
        .map(|r| (r.app.as_str(), r.files, r.bytes, r.consistent, &r.note))
        .collect();
    assert_eq!(
        seen,
        [
            ("blog", 2, 3_000_004, true, &None),
            ("shop", 1, 1, true, &None)
        ]
    );
    // The app was paused for the copy and goes on.
    assert!(e.v.h.docker.state.lock().unwrap().paused.is_empty());

    std::fs::remove_dir_all(data.join("uploads")).unwrap();
    std::fs::write(data.join("app.db"), "a bad migration").unwrap();
    std::fs::write(data.join("new"), "later").unwrap();
    let id = rows[0].snapshot_id.clone().unwrap();
    let (refused, begun) = e.restore(&id, true).await.unwrap_err();
    assert!(refused.contains("stop blog first"), "{refused}");
    assert!(!begun);
    assert_eq!(text(data.join("new")), "later");

    e.v.h.docker.state.lock().unwrap().containers.clear();
    e.restore(&id, false).await.unwrap();
    assert!(std::fs::read(data.join("cover")).unwrap() == photo);
    assert_eq!(text(data.join("app.db")), "rows");
    let mode = std::fs::metadata(data.join("app.db")).unwrap().mode();
    assert_eq!(mode & 0o7777, 0o600);
    assert!(!data.join("new").exists());
    assert_eq!(text(other.join("order")), "1", "another app's files stay");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lost_connection_stores_nothing_and_breaks_nothing() {
    let e = env().await;
    let data = e.v.mounted("blog", 1);
    std::fs::write(data.join("big"), vec![5u8; 20 << 20]).unwrap();
    e.run_app();

    // While it is saved.
    *e.bucket.breaks_after.lock().unwrap() = Some(1 << 20);
    let rows = e.back_up().await;
    assert_eq!(rows[0].snapshot_id, None);
    assert_eq!(
        rows[0].note.as_deref(),
        Some("restic failed: connection lost")
    );
    assert!(e.v.h.docker.state.lock().unwrap().paused.is_empty());
    // The helper is free again at once.
    *e.bucket.breaks_after.lock().unwrap() = None;
    let rows = e.back_up().await;
    let id = rows[0].snapshot_id.clone().expect("saved this time");
    e.v.h.docker.state.lock().unwrap().containers.clear();

    // While it is read back: the old files stay.
    std::fs::write(data.join("big"), "newer").unwrap();
    *e.bucket.breaks_after.lock().unwrap() = Some(1 << 20);
    let failed = e.restore(&id, false).await.unwrap_err();
    assert_eq!(failed, ("restic failed: connection lost".into(), true));
    assert_eq!(text(data.join("big")), "newer");

    // One that cannot be read at all costs nothing, even if the old files
    // were to be deleted first.
    e.bucket.store("blog", Vec::new());
    let empty = format!("{:064x}", e.bucket.stored.lock().unwrap().len());
    let (_, begun) = e.restore(&empty, true).await.unwrap_err();
    assert!(!begun);
    assert_eq!(text(data.join("big")), "newer");
    // The lost connection holds up nothing.
    *e.bucket.breaks_after.lock().unwrap() = None;
    e.restore(&id, true).await.unwrap();
    assert_eq!(std::fs::metadata(data.join("big")).unwrap().len(), 20 << 20);
}

#[tokio::test(flavor = "multi_thread")]
async fn one_volume_that_fails_does_not_take_the_next_with_it() {
    let e = env().await;
    let big = e.v.mounted("blog", 1);
    let small = e.v.mounted("shop", 2);
    std::fs::write(big.join("big"), vec![5u8; 20 << 20]).unwrap();
    std::fs::write(small.join("order"), "1").unwrap();
    *e.bucket.breaks_after.lock().unwrap() = Some(1 << 20);
    for _ in 0..5 {
        let rows = e.back_up().await;
        let saved: Vec<_> = rows.iter().map(|r| r.snapshot_id.is_some()).collect();
        assert_eq!(saved, [false, true], "{rows:?}");
    }
}

/// An archive that lost its end in the bucket, for example because the
/// server went down while it was saved.
#[tokio::test(flavor = "multi_thread")]
async fn half_an_archive_is_not_taken_for_a_whole_one() {
    let e = env().await;
    let data = e.v.mounted("blog", 1);
    std::fs::write(data.join("a"), vec![1u8; 300_000]).unwrap();
    std::fs::write(data.join("b"), "b").unwrap();
    let id = e.back_up().await[0].snapshot_id.clone().unwrap();
    std::fs::write(data.join("b"), "newer").unwrap();
    {
        let mut stored = e.bucket.stored.lock().unwrap();
        let archive = &mut stored.get_mut(&id).unwrap().1;
        let half = archive.len() / 2;
        archive.truncate(half);
    }
    let (why, _) = e.restore(&id, false).await.unwrap_err();
    assert!(why.contains("the archive is incomplete"), "{why}");
    assert_eq!(text(data.join("b")), "newer");
}

/// Files on disk, helper, panel, restic, bucket, and all the way back.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs restic and an S3 server; see crates/kh-deploy/tests/restic_s3.rs"]
async fn real_restic_brings_the_files_back() {
    let var = |name: &str, default: &str| std::env::var(name).unwrap_or(default.into());
    let v = VolumeEnv::start();
    let limit = Duration::from_secs(120);
    let restic = Restic::new(ResticConfig {
        restic: var("KH_TEST_RESTIC", "/usr/bin/restic").into(),
        cache_dir: v.root.join("restic-cache"),
        timeout: limit,
        long_timeout: limit,
        volume_timeout: limit,
        ca_file: std::env::var_os("KH_TEST_S3_CA").map(Into::into),
        allow_private_endpoint: true,
    });
    let target = target(
        &std::env::var("KH_TEST_S3_ENDPOINT").expect("KH_TEST_S3_ENDPOINT"),
        &var("KH_TEST_S3_BUCKET", "keelhost-it"),
        Some(format!("it-files-{}", std::process::id())),
        &var("KH_TEST_S3_ACCESS_KEY_ID", "testing"),
    );
    let secret = var("KH_TEST_S3_SECRET", "testing");
    let e = env_with(v, Arc::default(), Arc::new(restic), target, &secret).await;
    let data = e.v.mounted("blog", 1);
    let photo: Vec<u8> = (0..5_u32 << 20)
        .flat_map(|n| n.wrapping_mul(2_654_435_761).to_le_bytes())
        .collect();
    std::fs::create_dir(data.join("uploads")).unwrap();
    std::fs::write(data.join("uploads/photo.jpg"), &photo).unwrap();
    std::fs::hard_link(data.join("uploads/photo.jpg"), data.join("same")).unwrap();
    symlink("uploads/photo.jpg", data.join("cover")).unwrap();
    std::fs::write(data.join("app.db"), "rows").unwrap();

    let first = e.back_up().await.remove(0);
    assert_eq!((first.note, first.consistent), (None, true));
    let id = first.snapshot_id.unwrap();
    std::fs::remove_dir_all(data.join("uploads")).unwrap();
    std::fs::write(data.join("app.db"), "a bad migration").unwrap();

    // The panel's own snapshot has no such file, so restic fails before it
    // prints anything: not even "delete first" may touch the files.
    let run = e.store.last_backup_run().unwrap().unwrap();
    let (_, begun) = e
        .restore(&run.snapshot_id.unwrap(), true)
        .await
        .unwrap_err();
    assert!(!begun);
    assert_eq!(text(data.join("app.db")), "a bad migration");

    for delete_first in [false, true] {
        std::fs::write(data.join("later"), "x").unwrap();
        e.restore(&id, delete_first).await.unwrap();
        assert!(std::fs::read(data.join("cover")).unwrap() == photo);
        assert_eq!(std::fs::metadata(data.join("same")).unwrap().nlink(), 2);
        assert_eq!(text(data.join("app.db")), "rows");
        assert!(!data.join("later").exists());
    }
}
