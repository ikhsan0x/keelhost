#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicI64, Ordering};

use kh_core::backup::TargetFields;
use tokio::sync::Semaphore;

use super::restore::{fetch, install, select, snapshot_dir, verify};
use super::*;

const SNAP: &str = "6ed96590c45c95c2df16716e3b04b3af9e7b5d89d1490715eae39db3422920b5";
const SNAP2: &str = "6ed96590ffffffffffffffffffffffffffffffffffffffffffffffffffffffff";
const PASSWORD: &str = "correct horse battery staple";
const SECRET: &str = "s3cr3t/Access+Key";

fn target() -> BackupTarget {
    BackupTarget::new(TargetFields {
        endpoint: "https://abc123.r2.cloudflarestorage.com".into(),
        bucket: "kh-backups".into(),
        prefix: Some("vps-1".into()),
        region: Some("auto".into()),
        access_key_id: "AKIAEXAMPLE".into(),
    })
    .unwrap()
}

fn summary(id: &str) -> String {
    format!(
        "{{\"message_type\":\"status\",\"percent_done\":0.5}}\n\
         {{\"message_type\":\"summary\",\"files_new\":3,\"data_added\":710,\"total_files_processed\":3,\"snapshot_id\":\"{id}\"}}\n"
    )
}

type Behaviour = Box<dyn Fn(&ResticCommand) -> Result<String, BackupError> + Send + Sync>;

/// A restic stand-in: records commands, copies what a backup would
/// upload, and answers from `behaviour`.
struct FakeRestic {
    calls: Mutex<Vec<ResticCommand>>,
    behaviour: Behaviour,
    /// A copy of the staged directory, as `backup` saw it.
    uploaded: tempfile::TempDir,
    /// Modes seen at upload time: (dir, master key file).
    modes: Mutex<Option<(u32, u32)>>,
    /// Each gated restic call takes one permit. Permits add up, so one
    /// given before the call waits for it is not lost.
    gate: Option<Arc<Semaphore>>,
}

impl FakeRestic {
    fn new(behaviour: Behaviour) -> Self {
        Self {
            calls: Mutex::new(Vec::new()),
            behaviour,
            uploaded: tempfile::tempdir().unwrap(),
            modes: Mutex::new(None),
            gate: None,
        }
    }

    fn ok() -> Self {
        Self::new(Box::new(|cmd| match cmd {
            ResticCommand::Backup { .. } => Ok(summary(SNAP)),
            _ => Ok(String::new()),
        }))
    }

    fn names(&self) -> Vec<&'static str> {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .map(|c| match c {
                ResticCommand::Init => "init",
                ResticCommand::CheckAccess => "check",
                ResticCommand::Backup { .. } => "backup",
                ResticCommand::Snapshots => "snapshots",
                ResticCommand::Forget(_) => "forget",
                ResticCommand::Restore { .. } => "restore",
                ResticCommand::Unlock => "unlock",
                ResticCommand::VolumeSnapshots
                | ResticCommand::SaveVolume { .. }
                | ResticCommand::LoadVolume { .. } => panic!("see volumes/tests.rs"),
            })
            .collect()
    }

    fn copy_staged(&self, dir: &Path) {
        let modes = (
            std::fs::metadata(dir).unwrap().permissions().mode() & 0o777,
            std::fs::metadata(dir.join(KEY_FILE))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
        );
        *self.modes.lock().unwrap() = Some(modes);
        let dest = self.uploaded.path().join("panel");
        std::fs::create_dir_all(&dest).unwrap();
        for f in [STATE_FILE, KEY_FILE, MANIFEST_FILE] {
            std::fs::copy(dir.join(f), dest.join(f)).unwrap();
        }
        if let Ok(dumps) = std::fs::read_dir(dir.join(DATABASES_DIR)) {
            std::fs::create_dir_all(dest.join(DATABASES_DIR)).unwrap();
            for d in dumps.map(Result::unwrap) {
                let to = dest.join(DATABASES_DIR).join(d.file_name());
                std::fs::copy(d.path(), to).unwrap();
            }
        }
    }
}

impl ResticRunner for FakeRestic {
    fn run<'a>(
        &'a self,
        repo: &'a Repo,
        cmd: &'a ResticCommand,
    ) -> BoxFuture<'a, Result<String, BackupError>> {
        Box::pin(async move {
            assert_eq!(repo.password.as_str(), PASSWORD);
            self.calls.lock().unwrap().push(cmd.clone());
            if let Some(gate) = &self.gate {
                gate.acquire().await.unwrap().forget();
            }
            if let ResticCommand::Backup { dir } = cmd {
                self.copy_staged(dir);
            }
            (self.behaviour)(cmd)
        })
    }

    fn feed<'a>(
        &'a self,
        _: &'a Repo,
        _: &'a ResticCommand,
        _: Receiver<Piece>,
    ) -> BoxFuture<'a, Result<String, BackupError>> {
        panic!("see volumes/tests.rs")
    }

    fn pour<'a>(
        &'a self,
        _: &'a Repo,
        _: &'a ResticCommand,
        _: Sender<Piece>,
    ) -> BoxFuture<'a, Result<(), BackupError>> {
        panic!("see volumes/tests.rs")
    }
}

struct Env {
    store: Arc<Store>,
    backups: Arc<Backups>,
    restic: Arc<FakeRestic>,
    time: Arc<AtomicI64>,
    staging: tempfile::TempDir,
}

fn env(restic: FakeRestic) -> Env {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let key = Arc::new(MasterKey::generate().unwrap());
    let restic = Arc::new(restic);
    let time = Arc::new(AtomicI64::new(1_000_000));
    let t = time.clone();
    let staging = tempfile::tempdir().unwrap();
    let backups = Backups::new(
        store.clone(),
        key,
        restic.clone(),
        staging.path().join("backup-staging"),
        Arc::new(move || t.load(Ordering::SeqCst)),
    );
    Env {
        store,
        backups,
        restic,
        time,
        staging,
    }
}

async fn configured(restic: FakeRestic) -> Env {
    let e = env(restic);
    e.backups
        .configure(target(), SECRET, PASSWORD)
        .await
        .unwrap();
    e.restic.calls.lock().unwrap().clear();
    e
}

#[tokio::test]
async fn configuring_creates_the_repository_and_seals_the_secrets() {
    let e = env(FakeRestic::ok());
    let state = e
        .backups
        .configure(target(), SECRET, PASSWORD)
        .await
        .unwrap();
    assert_eq!(state, RepositoryState::Created);
    assert_eq!(e.restic.names(), ["init"]);
    assert_eq!(e.backups.target().unwrap(), Some(target()));
    // Only sealed bytes are stored; the plaintext appears nowhere.
    for name in [SECRET_KEY_NAME, PASSWORD_NAME] {
        let sealed = e.store.secret(BACKUP_SCOPE, name).unwrap().unwrap();
        let text = String::from_utf8_lossy(&sealed);
        assert!(!text.contains(PASSWORD) && !text.contains(SECRET));
    }
    let setting = e.store.setting(TARGET_SETTING).unwrap().unwrap();
    assert!(!setting.contains(SECRET) && !setting.contains(PASSWORD));
}

#[tokio::test]
async fn an_existing_repository_must_open_with_the_password() {
    let e = env(FakeRestic::new(Box::new(|cmd| match cmd {
        ResticCommand::Init => Err(BackupError::RepositoryExists),
        _ => Ok(String::new()),
    })));
    let state = e
        .backups
        .configure(target(), SECRET, PASSWORD)
        .await
        .unwrap();
    assert_eq!(state, RepositoryState::Existing);
    assert_eq!(e.restic.names(), ["init", "check"]);

    let e = env(FakeRestic::new(Box::new(|cmd| match cmd {
        ResticCommand::Init => Err(BackupError::RepositoryExists),
        _ => Err(BackupError::WrongPassword),
    })));
    let err = e
        .backups
        .configure(target(), SECRET, PASSWORD)
        .await
        .unwrap_err();
    assert!(matches!(err, BackupError::WrongPassword));
    // Nothing is stored when restic refuses.
    assert!(e.backups.target().unwrap().is_none());
    assert!(
        e.store
            .secret(BACKUP_SCOPE, PASSWORD_NAME)
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn weak_passwords_are_refused_before_restic_runs() {
    let e = env(FakeRestic::ok());
    let err = e
        .backups
        .configure(target(), SECRET, "short")
        .await
        .unwrap_err();
    assert!(matches!(err, BackupError::Invalid(_)));
    assert!(e.restic.names().is_empty());
}

#[tokio::test]
async fn a_backup_uploads_the_panel_and_cleans_up() {
    let e = configured(FakeRestic::ok()).await;
    // A failed run earlier left an alert open; a good run resolves it.
    e.store
        .open_alert(ALERT_KEY, "backup_failed", "Backups", "old", 1)
        .unwrap();
    let id = e.backups.run_now(BackupTrigger::Manual).await.unwrap();
    assert_eq!(e.restic.names(), ["unlock", "backup", "forget"]);
    let run = e.store.last_backup_run().unwrap().unwrap();
    assert_eq!(run.id, id);
    assert_eq!(run.state, "succeeded");
    assert_eq!(run.snapshot_id.as_deref(), Some(SNAP));
    assert_eq!((run.bytes_added, run.files), (Some(710), Some(3)));
    assert!(e.store.open_alert_keys().unwrap().is_empty());
    // The staged files were private while restic read them, and are gone.
    assert_eq!(*e.restic.modes.lock().unwrap(), Some((0o700, 0o600)));
    assert!(!e.staging.path().join("backup-staging/panel").exists());
    // The default retention was applied after the snapshot was stored.
    let calls = e.restic.calls.lock().unwrap().clone();
    assert_eq!(calls[2], ResticCommand::Forget(Retention::default()));
    // What was uploaded is a complete, restorable backup.
    let v = verify(&e.restic.uploaded.path().join("panel")).unwrap();
    assert_eq!(v.manifest.format, Manifest::FORMAT);
}

#[tokio::test]
async fn a_failed_backup_is_recorded_and_alerts() {
    let e = configured(FakeRestic::new(Box::new(|cmd| match cmd {
        ResticCommand::Backup { .. } => Err(BackupError::Restic("Fatal: unable to save".into())),
        _ => Ok(String::new()),
    })))
    .await;
    e.backups.run_now(BackupTrigger::Schedule).await.unwrap();
    // No retention pass without a new snapshot.
    assert_eq!(e.restic.names(), ["unlock", "backup"]);
    let run = e.store.last_backup_run().unwrap().unwrap();
    assert_eq!(run.state, "failed");
    assert!(run.error.unwrap().contains("unable to save"));
    assert_eq!(e.store.open_alert_keys().unwrap(), [ALERT_KEY]);
    assert!(!e.staging.path().join("backup-staging/panel").exists());
}

#[tokio::test]
async fn one_run_at_a_time() {
    let gate = Arc::new(Semaphore::new(0));
    let mut restic = FakeRestic::ok();
    restic.gate = Some(gate.clone());
    let e = env(restic);
    // Configure through the gate too.
    let b = e.backups.clone();
    let cfg = tokio::spawn(async move { b.configure(target(), SECRET, PASSWORD).await });
    while e.backups.activity().is_none() {
        tokio::task::yield_now().await;
    }
    assert!(matches!(
        e.backups.start(BackupTrigger::Manual),
        Err(BackupError::Busy(Activity::Backup))
    ));
    gate.add_permits(1);
    cfg.await.unwrap().unwrap();

    let id = e.backups.start(BackupTrigger::Manual).unwrap();
    assert_eq!(e.backups.activity(), Some(Activity::Backup));
    assert!(matches!(
        e.backups.start(BackupTrigger::Manual),
        Err(BackupError::Busy(Activity::Backup))
    ));
    assert!(matches!(
        e.backups.remove_target(),
        Err(BackupError::Busy(Activity::Backup))
    ));
    gate.add_permits(3); // unlock, backup and forget
    tokio::time::timeout(Duration::from_secs(30), async {
        while e.backups.activity().is_some() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the backup did not finish");
    assert_eq!(e.store.last_backup_run().unwrap().unwrap().id, id);
}

#[tokio::test]
async fn backups_need_a_target() {
    let e = env(FakeRestic::ok());
    assert!(matches!(
        e.backups.run_now(BackupTrigger::Manual).await,
        Err(BackupError::NotConfigured)
    ));
    assert!(e.store.last_backup_run().unwrap().is_none());
}

#[tokio::test]
async fn the_schedule_runs_daily_and_waits_after_a_failure() {
    let e = configured(FakeRestic::ok()).await;
    let now = || e.time.load(Ordering::SeqCst);
    // Disabled by default.
    assert!(!e.backups.due(now()).unwrap());
    e.backups
        .set_schedule(Schedule {
            enabled: true,
            retention: Retention::default(),
        })
        .unwrap();
    assert!(e.backups.due(now()).unwrap());
    e.backups.run_now(BackupTrigger::Schedule).await.unwrap();
    assert!(!e.backups.due(now()).unwrap());
    e.time.fetch_add(INTERVAL_SECS, Ordering::SeqCst);
    assert!(e.backups.due(now()).unwrap());

    // A failure waits RETRY_SECS before the next try.
    let id = e
        .store
        .start_backup_run(BackupTrigger::Schedule, now())
        .unwrap();
    e.store
        .finish_backup_run(id, &BackupOutcome::Failed("down".into()), now())
        .unwrap();
    assert!(!e.backups.due(now()).unwrap());
    e.time.fetch_add(RETRY_SECS, Ordering::SeqCst);
    assert!(e.backups.due(now()).unwrap());

    // Removing the target stops the schedule.
    e.backups.remove_target().unwrap();
    assert!(!e.backups.due(now()).unwrap());
    assert!(
        e.store
            .secret(BACKUP_SCOPE, SECRET_KEY_NAME)
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn startup_clears_interrupted_runs_and_leftover_files() {
    let e = configured(FakeRestic::ok()).await;
    e.store.start_backup_run(BackupTrigger::Manual, 5).unwrap();
    let left = e.staging.path().join("backup-staging/panel");
    std::fs::create_dir_all(&left).unwrap();
    std::fs::write(left.join(KEY_FILE), "secret").unwrap();
    e.backups.recover().unwrap();
    assert!(!left.exists());
    assert_eq!(e.store.last_backup_run().unwrap().unwrap().state, "failed");
}

#[test]
fn restic_output_is_parsed_strictly() {
    let s = parse_summary(&summary(SNAP)).unwrap();
    assert_eq!(s.snapshot_id, SNAP);
    assert!(parse_summary("{\"message_type\":\"summary\"}").is_err());
    assert!(parse_summary(&summary("../etc")).is_err());
    let list = format!(
        r#"[{{"id":"{SNAP}","time":"2026-12-17T22:00:00Z","paths":["/var/lib/keelhost/backup-staging/panel"],"hostname":"keelhost"}},
            {{"id":"not-an-id","time":"x"}}]"#
    );
    let parsed = parse_snapshots(&list).unwrap();
    assert_eq!(parsed.len(), 1);
    assert_eq!(
        snapshot_dir(&parsed[0]).unwrap(),
        Path::new("var/lib/keelhost/backup-staging/panel")
    );
    for paths in [
        vec!["relative/path".to_owned()],
        vec!["/var/../etc".to_owned()],
        vec!["/a".to_owned(), "/b".to_owned()],
        vec![],
        vec!["/has space".to_owned()],
    ] {
        let s = Snapshot {
            id: SNAP.into(),
            time: String::new(),
            paths,
        };
        assert!(snapshot_dir(&s).is_err(), "{:?}", s.paths);
    }
}

#[test]
fn snapshots_are_selected_unambiguously() {
    let snap = |id: &str| Snapshot {
        id: id.into(),
        time: String::new(),
        paths: vec![],
    };
    let list = vec![snap(SNAP), snap(SNAP2)];
    assert_eq!(select(&list, "latest").unwrap().id, SNAP2);
    assert_eq!(select(&list, SNAP).unwrap().id, SNAP);
    assert_eq!(select(&list, "6ed96590c45c").unwrap().id, SNAP);
    assert!(select(&list, "6ed96590").is_err()); // both match
    assert!(select(&list, "6ed9").is_err()); // too short
    assert!(select(&list, "--target=/").is_err());
    assert!(select(&[], "latest").is_err());
}

#[test]
fn restic_arguments_carry_no_secrets() {
    let repo = Repo {
        target: target(),
        secret_access_key: Zeroizing::new(SECRET.into()),
        password: Zeroizing::new(PASSWORD.into()),
    };
    let config = ResticConfig::default();
    let blog = AppName::parse("blog").unwrap();
    for cmd in [
        ResticCommand::Init,
        ResticCommand::CheckAccess,
        ResticCommand::Backup {
            dir: "/var/lib/keelhost/backup-staging/panel".into(),
        },
        ResticCommand::SaveVolume { app: blog.clone() },
        ResticCommand::LoadVolume {
            snapshot: SNAP.into(),
            app: blog,
        },
        ResticCommand::Snapshots,
        ResticCommand::VolumeSnapshots,
        ResticCommand::Unlock,
        ResticCommand::Forget(Retention::default()),
        ResticCommand::Restore {
            snapshot: SNAP.into(),
            target: "/var/lib/keelhost/restore".into(),
        },
    ] {
        let args: Vec<String> = restic::args(&config, &repo, &cmd)
            .into_iter()
            .map(|a| a.into_string().unwrap())
            .collect();
        let line = args.join(" ");
        assert!(!line.contains(PASSWORD) && !line.contains(SECRET), "{line}");
        assert_eq!(
            &args[..2],
            [
                "--repo",
                "s3:https://abc123.r2.cloudflarestorage.com/kh-backups/vps-1"
            ]
        );
        assert!(!line.contains("--cacert"));
    }
    let backup = restic::args(&config, &repo, &ResticCommand::Backup { dir: "/x".into() });
    // The path comes after `--`, so it can never read as an option.
    assert_eq!(backup[backup.len() - 2], "--");
    let forget = restic::args(
        &config,
        &repo,
        &ResticCommand::Forget(Retention {
            daily: 3,
            weekly: 0,
            monthly: 2,
        }),
    );
    let forget: Vec<String> = forget
        .into_iter()
        .map(|a| a.into_string().unwrap())
        .collect();
    assert!(forget.ends_with(&[
        "--keep-daily".into(),
        "3".into(),
        "--keep-monthly".into(),
        "2".into(),
        "--prune".into()
    ]));
    // The panel and the volumes: either tag will do.
    let tags = forget.windows(2).filter(|w| w[0] == "--tag");
    let tags: Vec<&str> = tags.map(|w| w[1].as_str()).collect();
    assert_eq!(tags, [SNAPSHOT_TAG, VOLUME_TAG]);
}

#[test]
fn a_volume_is_stored_and_read_under_one_name() {
    let repo = Repo {
        target: target(),
        secret_access_key: Zeroizing::new(SECRET.into()),
        password: Zeroizing::new(PASSWORD.into()),
    };
    let app = AppName::parse("blog").unwrap();
    let args = |cmd| -> Vec<String> {
        let all = restic::args(&ResticConfig::default(), &repo, &cmd);
        let all = all.into_iter().skip(4);
        all.map(|a| a.into_string().unwrap()).collect()
    };
    let save = args(ResticCommand::SaveVolume { app: app.clone() });
    assert_eq!(
        save.join(" "),
        "backup --json --stdin --stdin-filename blog.tar --host keelhost --tag keelhost-volume"
    );
    let snapshot = SNAP.to_owned();
    let load = args(ResticCommand::LoadVolume { snapshot, app });
    assert_eq!(load, ["dump", SNAP, "/blog.tar"]);
}

#[test]
fn restic_errors_are_sorted() {
    assert!(matches!(
        restic::classify("Fatal: wrong password or no key found\n"),
        BackupError::WrongPassword
    ));
    assert!(matches!(
        restic::classify(
            "Fatal: create key in repository at s3:... failed: repository master key and config already initialized\n"
        ),
        BackupError::RepositoryExists
    ));
    assert!(matches!(
        restic::classify(
            "Fatal: unable to open config file: Stat: The specified key does not exist.\nIs there a repository at the following location?\ns3:...\n"
        ),
        BackupError::NoRepository
    ));
    let other = restic::classify(&"line\n".repeat(50));
    assert!(matches!(other, BackupError::Restic(ref m) if m.lines().count() <= 6));
}

#[test]
fn only_public_endpoints_unless_testing() {
    let public: std::net::SocketAddr = "93.184.216.34:443".parse().unwrap();
    let private: std::net::SocketAddr = "10.0.0.5:443".parse().unwrap();
    let meta: std::net::SocketAddr = "169.254.169.254:443".parse().unwrap();
    assert!(restic::pick_address("s3.example.com", &[public], false).is_ok());
    assert!(restic::pick_address("s3.example.com", &[public, private], false).is_err());
    assert!(restic::pick_address("s3.example.com", &[meta], false).is_err());
    assert!(restic::pick_address("s3.example.com", &[], false).is_err());
    assert!(restic::pick_address("s3.example.com", &[private], true).is_ok());
}

/// A restic that serves one uploaded backup back.
fn restoring_restic(uploaded: &Path, path_in_snapshot: &str) -> FakeRestic {
    let source = uploaded.to_path_buf();
    let path = path_in_snapshot.to_owned();
    FakeRestic::new(Box::new(move |cmd| match cmd {
        ResticCommand::Snapshots => Ok(format!(
            r#"[{{"id":"{SNAP}","time":"2026-12-17T22:00:00Z","paths":["{path}"]}}]"#
        )),
        ResticCommand::Restore { snapshot, target } => {
            assert_eq!(snapshot, SNAP);
            let dest = target.join(path.trim_start_matches('/'));
            std::fs::create_dir_all(&dest).unwrap();
            for f in [STATE_FILE, KEY_FILE, MANIFEST_FILE] {
                std::fs::copy(source.join(f), dest.join(f)).unwrap();
            }
            Ok(String::new())
        }
        _ => Ok(String::new()),
    }))
}

#[tokio::test]
async fn a_backup_restores_onto_a_new_server() {
    // Make a backup on the "old server".
    let old = configured(FakeRestic::ok()).await;
    old.store.set_setting("public_ipv4", "203.0.113.7").unwrap();
    old.store.create_bootstrap_token("bt", 100).unwrap();
    let user_id = old
        .store
        .create_first_user("bt", "owner", "h", b"s", &[], 10)
        .unwrap();
    let token = kh_store::api_tokens::NewApiToken {
        token_hash: "t",
        user_id,
        name: "ci",
        rights: &["read"],
        apps: None,
        expires_at: i64::MAX,
    };
    old.store.create_api_token(&token, 20).unwrap();
    old.backups.run_now(BackupTrigger::Manual).await.unwrap();
    let uploaded = old.restic.uploaded.path().join("panel");

    // Fetch it on the "new server".
    let restic = restoring_restic(&uploaded, "/var/lib/keelhost/backup-staging/panel");
    let repo = old.backups.repo().unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let (dir, snap) = fetch(&restic, &repo, "latest", scratch.path())
        .await
        .unwrap();
    assert_eq!(snap.id, SNAP);
    let verified = verify(&dir).unwrap();

    // Install over a fresh panel's database.
    let state_dir = tempfile::tempdir().unwrap();
    drop(Store::open(&state_dir.path().join(STATE_FILE)).unwrap());
    let done = install(&verified, state_dir.path(), 77).unwrap();
    assert!(
        done.moved_aside
            .iter()
            .any(|p| p.ends_with("state.db.before-restore-77"))
    );
    let restored = Store::open(&state_dir.path().join(STATE_FILE)).unwrap();
    assert_eq!(
        restored.setting("public_ipv4").unwrap().as_deref(),
        Some("203.0.113.7")
    );
    // It may have been revoked since the backup was made.
    assert_eq!(done.tokens_ended, 1);
    assert!(restored.api_token("t").unwrap().is_none());
    assert!(restored.owner().unwrap().is_some());
    let mode = std::fs::metadata(state_dir.path().join(STATE_FILE))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
    // The restored key opens the restored secrets.
    let sealed = restored
        .secret(BACKUP_SCOPE, PASSWORD_NAME)
        .unwrap()
        .unwrap();
    let plain = verified
        .key
        .open(BACKUP_SCOPE, PASSWORD_NAME, &sealed)
        .unwrap();
    assert_eq!(plain.as_slice(), PASSWORD.as_bytes());
}

#[tokio::test]
async fn damaged_or_mismatched_backups_are_refused() {
    let old = configured(FakeRestic::ok()).await;
    old.backups.run_now(BackupTrigger::Manual).await.unwrap();
    let good = old.restic.uploaded.path().join("panel");
    let copy = || {
        let d = tempfile::tempdir().unwrap();
        for f in [STATE_FILE, KEY_FILE, MANIFEST_FILE] {
            std::fs::copy(good.join(f), d.path().join(f)).unwrap();
        }
        d
    };

    // Another server's master key: the manifest no longer matches.
    let d = copy();
    let other = MasterKey::generate().unwrap();
    std::fs::write(d.path().join(KEY_FILE), other.to_hex().as_str()).unwrap();
    assert!(verify(d.path()).is_err());

    // A key that matches a rewritten manifest still has to open the data.
    let d = copy();
    std::fs::write(d.path().join(KEY_FILE), other.to_hex().as_str()).unwrap();
    let mut m: Manifest =
        serde_json::from_slice(&std::fs::read(d.path().join(MANIFEST_FILE)).unwrap()).unwrap();
    m.master_key_id = other.id_hex();
    std::fs::write(
        d.path().join(MANIFEST_FILE),
        serde_json::to_vec(&m).unwrap(),
    )
    .unwrap();
    assert!(verify(d.path()).is_err());

    // A damaged database.
    let d = copy();
    std::fs::write(d.path().join(STATE_FILE), b"not a database").unwrap();
    assert!(verify(d.path()).is_err());

    // Links are not followed.
    let d = copy();
    std::fs::remove_file(d.path().join(KEY_FILE)).unwrap();
    std::os::unix::fs::symlink("/etc/hostname", d.path().join(KEY_FILE)).unwrap();
    assert!(verify(d.path()).is_err());

    // A future format.
    let d = copy();
    let text = std::fs::read_to_string(d.path().join(MANIFEST_FILE))
        .unwrap()
        .replace("\"format\": 1", "\"format\": 2");
    std::fs::write(d.path().join(MANIFEST_FILE), text).unwrap();
    assert!(verify(d.path()).is_err());

    // A snapshot whose path tries to leave the restore directory.
    let restic = restoring_restic(&good, "/../../etc");
    let repo = old.backups.repo().unwrap();
    let scratch = tempfile::tempdir().unwrap();
    assert!(
        fetch(&restic, &repo, "latest", scratch.path())
            .await
            .is_err()
    );
    assert!(!restic.names().contains(&"restore"));
}

/// Leaves one dump and reports the problems it was given.
struct FakeDumps(Mutex<Vec<String>>);

impl DumpAll for FakeDumps {
    fn dump_all<'a>(&'a self, dir: &'a Path) -> BoxFuture<'a, Vec<String>> {
        Box::pin(async move {
            std::fs::write(dir.join("blog.dump"), "PGDMP").unwrap();
            self.0.lock().unwrap().clone()
        })
    }
}

#[tokio::test]
async fn databases_are_backed_up_and_a_missing_one_alerts() {
    let e = configured(FakeRestic::ok()).await;
    let dumps = Arc::new(FakeDumps(Mutex::new(vec!["shop: not running".into()])));
    e.backups.include_databases(dumps.clone());
    e.backups.run_now(BackupTrigger::Manual).await.unwrap();
    let uploaded = e.restic.uploaded.path().join("panel");
    let dump = uploaded.join(DATABASES_DIR).join("blog.dump");
    assert_eq!(std::fs::read(dump).unwrap(), b"PGDMP");
    assert_eq!(
        e.store.last_backup_run().unwrap().unwrap().state,
        "succeeded"
    );
    let alerts = e.store.alerts(true, 10).unwrap();
    assert!(alerts[0].message.contains("shop: not running"));
    dumps.0.lock().unwrap().clear();
    e.backups.run_now(BackupTrigger::Manual).await.unwrap();
    assert!(e.store.alerts(true, 10).unwrap().is_empty());

    // On a new server the dumps are put where the owner can load them.
    let state = tempfile::tempdir().unwrap();
    let verified = restore::verify(&uploaded).unwrap();
    let installed = restore::install(&verified, state.path(), 5).unwrap();
    let kept = installed.dumps.unwrap();
    assert_eq!(kept, state.path().join("restored-databases-5"));
    assert_eq!(std::fs::read(kept.join("blog.dump")).unwrap(), b"PGDMP");
}
