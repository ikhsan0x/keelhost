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
//! and `KH_TEST_S3_SECRET` (default `testing`, which moto accepts).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::os::unix::fs::DirBuilderExt;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use kh_core::backup::{BackupTarget, TargetFields};
use kh_deploy::backup::restic::{Restic, ResticConfig};
use kh_deploy::backup::{BackupError, Backups, Repo, RepositoryState, restore};
use kh_secrets::MasterKey;
use kh_store::Store;
use kh_store::backups::BackupTrigger;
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
