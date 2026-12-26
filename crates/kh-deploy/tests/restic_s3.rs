//! Backup and restore with the real `restic` against an S3 server,
//! through the pinned proxy. Ignored by default: it needs restic and an
//! S3-compatible server with TLS on a host name.
//!
//! ```text
//! KH_TEST_S3_ENDPOINT=https://s3.example.com:9443 \
//! KH_TEST_S3_CA=/path/to/cert.pem \
//! cargo test -p kh-deploy --test restic_s3 -- --ignored
//! ```
//!
//! The endpoint's host must resolve (for example through `/etc/hosts`) to
//! the server, and the bucket (`KH_TEST_S3_BUCKET`, default `keelhost-it`)
//! must exist. Private addresses are allowed in this test only. Optional:
//! `KH_TEST_RESTIC` (default `/usr/bin/restic`), `KH_TEST_S3_ACCESS_KEY_ID`
//! and `KH_TEST_S3_SECRET` (default `testing`, which moto accepts). moto
//! needs `S3_IGNORE_SUBDOMAIN_BUCKETNAME=true`, or it takes the first part of
//! the host for the bucket.
//!
//! `real_restic_brings_the_files_back` in `tests/integration` reads the same
//! variables and adds the real helper.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::os::unix::fs::DirBuilderExt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use kh_core::backup::{BackupTarget, TargetFields};
use kh_deploy::HelperError;
use kh_deploy::backup::restic::{Restic, ResticConfig};
use kh_deploy::backup::{BackupError, Backups, BoxFuture, Repo, RepositoryState, restore};
use kh_deploy::volumes::{Exported, ImportError, Imported, Piece, VolumeTransfer, Volumes};
use kh_protocol::{AppName, LeftOut, VolumeInfo, VolumeKind};
use kh_secrets::MasterKey;
use kh_store::Store;
use kh_store::backups::BackupTrigger;
use tokio::sync::mpsc::{Receiver, Sender};
use zeroize::Zeroizing;

const PASSWORD: &str = "integration test repository password";

fn env(name: &str, default: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| default.to_owned())
}

fn target(prefix: &str) -> BackupTarget {
    BackupTarget::new(TargetFields {
        endpoint: std::env::var("KH_TEST_S3_ENDPOINT").expect("KH_TEST_S3_ENDPOINT"),
        bucket: env("KH_TEST_S3_BUCKET", "keelhost-it"),
        prefix: Some(prefix.to_owned()),
        region: Some("us-east-1".into()),
        access_key_id: env("KH_TEST_S3_ACCESS_KEY_ID", "testing"),
    })
    .unwrap()
}

fn restic(cache: PathBuf) -> Restic {
    Restic::new(ResticConfig {
        restic: env("KH_TEST_RESTIC", "/usr/bin/restic").into(),
        cache_dir: cache,
        timeout: Duration::from_secs(60),
        long_timeout: Duration::from_secs(120),
        volume_timeout: Duration::from_secs(120),
        ca_file: Some(
            std::env::var("KH_TEST_S3_CA")
                .expect("KH_TEST_S3_CA")
                .into(),
        ),
        allow_private_endpoint: true,
    })
}

#[tokio::test]
#[ignore = "needs restic and an S3 server; see the module docs"]
async fn backup_then_restore_on_a_new_server() {
    let secret = env("KH_TEST_S3_SECRET", "testing");
    let prefix = format!("it-{}", std::process::id());
    let old = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(&old.path().join("state.db")).unwrap());
    store
        .set_setting("server.public_ipv4", "203.0.113.10")
        .unwrap();
    let key = Arc::new(MasterKey::generate().unwrap());
    let backups = Backups::new(
        store.clone(),
        key.clone(),
        Arc::new(restic(old.path().join("restic-cache"))),
        old.path().join("backup-staging"),
        Arc::new(kh_store::now),
    );

    // Create, reopen, and refuse a wrong password.
    let state = backups
        .configure(target(&prefix), &secret, PASSWORD)
        .await
        .unwrap();
    assert_eq!(state, RepositoryState::Created);
    let state = backups
        .configure(target(&prefix), &secret, PASSWORD)
        .await
        .unwrap();
    assert_eq!(state, RepositoryState::Existing);
    let wrong = backups
        .configure(target(&prefix), &secret, "another password, quite long")
        .await;
    assert!(
        matches!(wrong, Err(BackupError::WrongPassword)),
        "{wrong:?}"
    );

    // Two backups; retention runs after each.
    for _ in 0..2 {
        backups.run_now(BackupTrigger::Manual).await.unwrap();
        let run = store.last_backup_run().unwrap().unwrap();
        assert_eq!(run.state, "succeeded", "{:?}", run.error);
        assert!(run.snapshot_id.is_some());
    }
    assert!(!old.path().join("backup-staging").join("panel").exists());
    let snaps = backups.snapshots().await.unwrap();
    assert_eq!(snaps.len(), 2, "{snaps:?}");

    // A new server: fetch, verify and install.
    let new = tempfile::tempdir().unwrap();
    let work = new.path().join("restore");
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&work)
        .unwrap();
    let into = work.join("files");
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&into)
        .unwrap();
    let runner = restic(work.join("cache"));
    let repo = Repo {
        target: target(&prefix),
        secret_access_key: Zeroizing::new(secret.clone()),
        password: Zeroizing::new(PASSWORD.to_owned()),
    };
    let (dir, snap) = restore::fetch(&runner, &repo, "latest", &into)
        .await
        .unwrap();
    assert_eq!(snap.id, snaps[0].id);
    let verified = restore::verify(&dir).unwrap();
    assert_eq!(verified.key.id_hex(), key.id_hex());
    restore::install(&verified, new.path(), kh_store::now()).unwrap();
    let restored = Store::open(&new.path().join("state.db")).unwrap();
    assert_eq!(
        restored.setting("server.public_ipv4").unwrap().as_deref(),
        Some("203.0.113.10")
    );
    assert!(restored.setting("backup.target").unwrap().is_some());
}

/// Two volumes without a helper: `blog` holds 5 MB, `half` breaks off.
struct TwoVolumes {
    blog: Vec<u8>,
    back: Mutex<Vec<u8>>,
}

fn app(name: &str) -> AppName {
    AppName::parse(name).unwrap()
}

impl VolumeTransfer for TwoVolumes {
    fn volumes(&self) -> BoxFuture<'_, Result<Volumes, HelperError>> {
        let list = ["blog", "half"]
            .map(|name| VolumeInfo {
                app: app(name),
                kind: VolumeKind::App,
                mounted: true,
                size_bytes: 64 << 20,
                used_bytes: Some(5 << 20),
                avail_bytes: None,
            })
            .to_vec();
        Box::pin(async move {
            Ok(Volumes {
                list,
                truncated: false,
            })
        })
    }

    fn export<'a>(
        &'a self,
        app: &'a AppName,
        out: Sender<Piece>,
    ) -> BoxFuture<'a, Result<Exported, HelperError>> {
        Box::pin(async move {
            for piece in self.blog.chunks(64 << 10) {
                out.send(Piece::Data(piece.to_vec())).await.unwrap();
            }
            if app.as_str() == "half" {
                return Err(HelperError::Unavailable("the helper is gone".into()));
            }
            out.send(Piece::End).await.unwrap();
            Ok(Exported {
                files: 1,
                bytes: self.blog.len() as u64,
                consistent: true,
                left_out: LeftOut::default(),
            })
        })
    }

    fn import<'a>(
        &'a self,
        _: &'a AppName,
        _: bool,
        mut input: Receiver<Piece>,
    ) -> BoxFuture<'a, Result<Imported, ImportError>> {
        Box::pin(async move {
            let mut back = Vec::new();
            while let Some(Piece::Data(data)) = input.recv().await {
                back.extend(data);
            }
            let bytes = back.len() as u64;
            *self.back.lock().unwrap() = back;
            Ok(Imported { files: 1, bytes })
        })
    }
}

#[tokio::test]
#[ignore = "needs restic and an S3 server; see the module docs"]
async fn volumes_go_to_the_bucket_and_come_back() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(&dir.path().join("state.db")).unwrap());
    let backups = Backups::new(
        store.clone(),
        Arc::new(MasterKey::generate().unwrap()),
        Arc::new(restic(dir.path().join("restic-cache"))),
        dir.path().join("backup-staging"),
        Arc::new(kh_store::now),
    );
    let prefix = format!("it-volumes-{}", std::process::id());
    let secret = env("KH_TEST_S3_SECRET", "testing");
    backups
        .configure(target(&prefix), &secret, PASSWORD)
        .await
        .unwrap();
    // Not a repeating pattern, so that restic cannot store it once.
    let blog: Vec<u8> = (0..5_u32 << 18)
        .flat_map(|n| n.wrapping_mul(2_654_435_761).to_le_bytes())
        .collect();
    let volumes = Arc::new(TwoVolumes {
        blog: blog.clone(),
        back: Mutex::default(),
    });
    backups.include_volumes(volumes.clone());

    // The one that broke off must not leave a snapshot, and must not cost
    // the other one or the panel's own.
    for _ in 0..2 {
        backups.run_now(BackupTrigger::Manual).await.unwrap();
        let run = store.last_backup_run().unwrap().unwrap();
        assert_eq!(run.state, "succeeded", "{:?}", run.error);
    }
    // Retention counted them apart. How many of one day stay depends on
    // restic's version.
    assert!(!backups.snapshots().await.unwrap().is_empty());
    let saved = backups.volume_snapshots().await.unwrap();
    assert!(!saved.is_empty());
    assert!(saved.iter().all(|s| s.volume_app() == Some(app("blog"))));

    let restore = backups.begin_restore().unwrap();
    restore.check(&app("blog"), &saved[0].id).await.unwrap();
    assert!(restore.check(&app("half"), &saved[0].id).await.is_err());
    restore
        .run(&app("blog"), &saved[0].id, false)
        .await
        .unwrap();
    assert!(*volumes.back.lock().unwrap() == blog, "the bytes differ");
}
