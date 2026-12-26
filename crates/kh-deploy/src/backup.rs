//! Off-site backups of the panel with restic.
//!
//! A backup is the panel's own state: a consistent copy of `state.db`
//! (apps, users, sealed secrets, the audit log), the master key that
//! unseals those secrets, a small manifest, and a dump of each app's
//! database (ADR-0019). They are staged in a
//! private directory, uploaded with `restic backup` to an S3-compatible
//! bucket, and the staging directory is removed. Then come the files in
//! the apps' volumes, one snapshot each (ADR-0023, see [`volumes`]).
//! restic encrypts everything with the repository password, which the
//! admin chooses and the panel never shows again.
//!
//! The panel (not the root helper) runs restic. It owns every file in the
//! first snapshot; the volumes come from the helper as a stream. restic
//! reaches the network only through [`proxy::PinnedProxy`], which allows
//! the configured endpoint alone.
//!
//! The panel is restored offline, by root with `keel restore`, using
//! [`restore`]; it never overwrites its own database. It does put the
//! files of an app back, with the app stopped.

#[cfg(test)]
pub(crate) mod fake;
mod proxy;
pub mod restic;
pub mod restore;
#[cfg(test)]
mod tests;
mod volumes;

use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Duration;

use kh_core::backup::{BackupTarget, Retention, Schedule};
use kh_jobs::Clock;
use kh_protocol::AppName;
use kh_secrets::MasterKey;
use kh_store::Store;
use kh_store::backups::{BackupOutcome, BackupTrigger};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::sync::mpsc::{Receiver, Sender};
use zeroize::Zeroizing;

use crate::HelperError;
use crate::database::DumpAll;
use crate::volumes::{Piece, VolumeTransfer};

pub use proxy::PinnedProxy;
pub use restic::{Restic, ResticConfig};
pub use volumes::{RestoreFailure, VolumeRestore, volume_file};

/// Sealed secrets live under this scope.
pub const BACKUP_SCOPE: &str = "backup";
pub const SECRET_KEY_NAME: &str = "secret_access_key";
pub const PASSWORD_NAME: &str = "password";
/// Settings keys (JSON values).
pub const TARGET_SETTING: &str = "backup.target";
pub const SCHEDULE_SETTING: &str = "backup.schedule";
/// Every snapshot carries this host name and tag, so a restore on a new
/// server (with another host name) finds them.
pub const SNAPSHOT_HOST: &str = "keelhost";
pub const SNAPSHOT_TAG: &str = "keelhost-panel";
/// The tag of a snapshot that holds one app's volume.
pub const VOLUME_TAG: &str = "keelhost-volume";
/// The files in a snapshot.
pub const MANIFEST_FILE: &str = "manifest.json";
pub const STATE_FILE: &str = "state.db";
pub const KEY_FILE: &str = "master-key";
/// Directory with one dump per database, named after its app.
pub const DATABASES_DIR: &str = "databases";
/// Alert key for failed backups.
pub const ALERT_KEY: &str = "backup";

/// A scheduled backup runs once this long after the last good one.
pub const INTERVAL_SECS: i64 = 24 * 60 * 60;
/// After a failure the schedule waits this long before trying again.
pub const RETRY_SECS: i64 = 60 * 60;
/// How often the scheduler looks.
const CHECK_EVERY: Duration = Duration::from_secs(5 * 60);

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// What the bucket is being used for. One thing at a time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Activity {
    Backup,
    Restore,
}

impl std::fmt::Display for Activity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Activity::Backup => "a backup is already running",
            Activity::Restore => "a volume is being restored",
        })
    }
}

#[derive(Debug, Error)]
pub enum BackupError {
    #[error("backups are not set up")]
    NotConfigured,
    #[error("{0}")]
    Busy(Activity),
    #[error("{0}")]
    Invalid(String),
    #[error("the repository password does not open this repository")]
    WrongPassword,
    #[error("a repository already exists there")]
    RepositoryExists,
    #[error("there is no restic repository at the target")]
    NoRepository,
    #[error("cannot reach the backup endpoint: {0}")]
    Unreachable(String),
    #[error("restic failed: {0}")]
    Restic(String),
    #[error("restic took longer than {0:?}")]
    Timeout(Duration),
    #[error("{0}")]
    Helper(#[from] HelperError),
    /// The other side of a volume transfer stopped, which says why.
    #[error("the transfer broke off")]
    Interrupted,
    #[error("{0}")]
    Io(String),
    #[error("{0}")]
    Store(#[from] kh_store::StoreError),
    #[error("{0}")]
    Secret(#[from] kh_secrets::SecretError),
}

impl BackupError {
    /// The endpoint or restic failed on the way, as opposed to a refusal
    /// or a mistake in what was asked.
    pub fn is_upstream(&self) -> bool {
        matches!(
            self,
            BackupError::Unreachable(_)
                | BackupError::Restic(_)
                | BackupError::Timeout(_)
                | BackupError::Helper(_)
        )
    }
}

/// Everything restic needs to open the repository.
pub struct Repo {
    pub target: BackupTarget,
    pub secret_access_key: Zeroizing<String>,
    pub password: Zeroizing<String>,
}

impl std::fmt::Debug for Repo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Repo")
            .field("repository", &self.target.repository())
            .finish_non_exhaustive()
    }
}

/// The restic commands the panel and `keel` use. Nothing else can be run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResticCommand {
    Init,
    /// `cat config`: proves the password opens an existing repository.
    CheckAccess,
    Backup {
        dir: PathBuf,
    },
    /// Reads one volume's archive from [`ResticRunner::feed`].
    SaveVolume {
        app: AppName,
    },
    /// Writes it to [`ResticRunner::pour`].
    LoadVolume {
        /// A full 64-character snapshot id.
        snapshot: String,
        app: AppName,
    },
    Snapshots,
    VolumeSnapshots,
    /// Removes the locks of restic processes that no longer exist.
    Unlock,
    Forget(Retention),
    Restore {
        /// A full 64-character snapshot id.
        snapshot: String,
        target: PathBuf,
    },
}

/// Runs restic. [`Restic`] does it for real; tests use a fake.
pub trait ResticRunner: Send + Sync + 'static {
    /// Returns restic's standard output.
    fn run<'a>(
        &'a self,
        repo: &'a Repo,
        cmd: &'a ResticCommand,
    ) -> BoxFuture<'a, Result<String, BackupError>>;

    /// Like `run`, with what comes through `input` as restic's standard
    /// input. If that breaks off, nothing is stored.
    fn feed<'a>(
        &'a self,
        repo: &'a Repo,
        cmd: &'a ResticCommand,
        input: Receiver<Piece>,
    ) -> BoxFuture<'a, Result<String, BackupError>>;

    /// Sends restic's standard output to `out`, and [`Piece::End`] once
    /// restic ended well.
    fn pour<'a>(
        &'a self,
        repo: &'a Repo,
        cmd: &'a ResticCommand,
        out: Sender<Piece>,
    ) -> BoxFuture<'a, Result<(), BackupError>>;
}

/// One snapshot, as `restic snapshots --json` lists it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snapshot {
    pub id: String,
    /// RFC 3339, as restic prints it.
    pub time: String,
    #[serde(default)]
    pub paths: Vec<String>,
}

pub fn is_snapshot_id(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

/// Parses `snapshots --json`, keeping only well-formed ids, oldest first.
pub fn parse_snapshots(json: &str) -> Result<Vec<Snapshot>, BackupError> {
    let list: Vec<Snapshot> = serde_json::from_str(json.trim())
        .map_err(|e| BackupError::Restic(format!("unexpected snapshot list: {e}")))?;
    Ok(list.into_iter().filter(|s| is_snapshot_id(&s.id)).collect())
}

/// What `backup --json` reports at the end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Summary {
    pub snapshot_id: String,
    pub bytes_added: u64,
    pub files: u64,
}

/// Finds the `summary` message in `backup --json` output.
pub fn parse_summary(out: &str) -> Result<Summary, BackupError> {
    #[derive(Deserialize)]
    struct Line {
        message_type: String,
        #[serde(default)]
        snapshot_id: Option<String>,
        #[serde(default)]
        data_added: u64,
        #[serde(default)]
        total_files_processed: u64,
    }
    out.lines()
        .filter_map(|l| serde_json::from_str::<Line>(l).ok())
        .filter(|l| l.message_type == "summary")
        .find_map(|l| {
            let id = l.snapshot_id.filter(|id| is_snapshot_id(id))?;
            Some(Summary {
                snapshot_id: id,
                bytes_added: l.data_added,
                files: l.total_files_processed,
            })
        })
        .ok_or_else(|| BackupError::Restic("restic did not report a snapshot".into()))
}

/// Written next to the files in each snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub format: u32,
    pub keelhost_version: String,
    pub created_at: i64,
    /// Identifies the master key in the snapshot without revealing it.
    pub master_key_id: String,
}

impl Manifest {
    pub const FORMAT: u32 = 1;
}

/// Whether [`Backups::configure`] made a new repository or opened one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RepositoryState {
    Created,
    Existing,
}

/// Backups for one panel: configuration, runs and the schedule.
pub struct Backups {
    store: Arc<Store>,
    key: Arc<MasterKey>,
    runner: Arc<dyn ResticRunner>,
    /// Holds the files of the backup being made; private to the panel.
    staging_root: PathBuf,
    clock: Clock,
    activity: Mutex<Option<Activity>>,
    databases: OnceLock<Arc<dyn DumpAll>>,
    volumes: OnceLock<Arc<dyn VolumeTransfer>>,
}

impl std::fmt::Debug for Backups {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Backups")
            .field("staging_root", &self.staging_root)
            .finish_non_exhaustive()
    }
}

/// Lets others use the bucket when a run or a configuration change ends.
struct Busy(Arc<Backups>);

impl Drop for Busy {
    fn drop(&mut self) {
        *self.0.current() = None;
    }
}

/// Removes the staging directory (which holds the master key) however the
/// run ends.
struct Staging(PathBuf);

impl Drop for Staging {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn io(e: std::io::Error) -> BackupError {
    BackupError::Io(e.to_string())
}

/// Creates a directory only the panel's user can enter.
fn private_dir(path: &std::path::Path) -> Result<(), BackupError> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
        .map_err(io)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).map_err(io)
}

/// Writes a new file readable only by the panel's user.
fn private_file(path: &std::path::Path, bytes: &[u8]) -> Result<(), BackupError> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .map_err(io)?;
    f.write_all(bytes).map_err(io)?;
    f.sync_all().map_err(io)
}

impl Backups {
    pub fn new(
        store: Arc<Store>,
        key: Arc<MasterKey>,
        runner: Arc<dyn ResticRunner>,
        staging_root: PathBuf,
        clock: Clock,
    ) -> Arc<Self> {
        Arc::new(Self {
            store,
            key,
            runner,
            staging_root,
            clock,
            activity: Mutex::new(None),
            databases: OnceLock::new(),
            volumes: OnceLock::new(),
        })
    }

    /// Has every backup also hold a dump of each app's database.
    pub fn include_databases(&self, databases: Arc<dyn DumpAll>) {
        let _ = self.databases.set(databases);
    }

    /// Has every backup also hold the files in each app's volume.
    pub fn include_volumes(&self, volumes: Arc<dyn VolumeTransfer>) {
        let _ = self.volumes.set(volumes);
    }

    fn now(&self) -> i64 {
        (self.clock)()
    }

    /// Call once at startup: fails runs a previous process left behind and
    /// removes any staging directory it did not clean up.
    pub fn recover(&self) -> Result<(), BackupError> {
        self.store.fail_interrupted_backups(self.now())?;
        let staged = self.staging_root.join("panel");
        if staged.exists() {
            std::fs::remove_dir_all(&staged).map_err(io)?;
        }
        Ok(())
    }

    fn current(&self) -> MutexGuard<'_, Option<Activity>> {
        self.activity.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn claim(self: &Arc<Self>, activity: Activity) -> Result<Busy, BackupError> {
        let mut current = self.current();
        if let Some(other) = *current {
            return Err(BackupError::Busy(other));
        }
        *current = Some(activity);
        drop(current);
        Ok(Busy(self.clone()))
    }

    /// What is going on right now.
    pub fn activity(&self) -> Option<Activity> {
        *self.current()
    }

    pub fn target(&self) -> Result<Option<BackupTarget>, BackupError> {
        match self.store.setting(TARGET_SETTING)? {
            Some(json) => serde_json::from_str(&json)
                .map(Some)
                .map_err(|e| BackupError::Invalid(format!("stored backup target is invalid: {e}"))),
            None => Ok(None),
        }
    }

    pub fn schedule(&self) -> Result<Schedule, BackupError> {
        match self.store.setting(SCHEDULE_SETTING)? {
            Some(json) => serde_json::from_str(&json).map_err(|e| {
                BackupError::Invalid(format!("stored backup schedule is invalid: {e}"))
            }),
            None => Ok(Schedule::default()),
        }
    }

    pub fn set_schedule(&self, schedule: Schedule) -> Result<(), BackupError> {
        schedule
            .retention
            .check()
            .map_err(|e| BackupError::Invalid(e.to_string()))?;
        let json =
            serde_json::to_string(&schedule).map_err(|e| BackupError::Invalid(e.to_string()))?;
        self.store.set_setting(SCHEDULE_SETTING, &json)?;
        Ok(())
    }

    /// The stored target with its secrets unsealed.
    fn repo(&self) -> Result<Repo, BackupError> {
        let target = self.target()?.ok_or(BackupError::NotConfigured)?;
        let open = |name: &str| -> Result<Zeroizing<String>, BackupError> {
            let sealed = self
                .store
                .secret(BACKUP_SCOPE, name)?
                .ok_or(BackupError::NotConfigured)?;
            let plain = self.key.open(BACKUP_SCOPE, name, &sealed)?;
            String::from_utf8(plain.to_vec())
                .map(Zeroizing::new)
                .map_err(|_| BackupError::Invalid("stored backup secret is not text".into()))
        };
        Ok(Repo {
            target,
            secret_access_key: open(SECRET_KEY_NAME)?,
            password: open(PASSWORD_NAME)?,
        })
    }

    /// Checks a new target with restic (creating the repository, or
    /// opening an existing one with the given password) and stores it.
    /// Nothing is stored unless restic succeeds.
    pub async fn configure(
        self: &Arc<Self>,
        target: BackupTarget,
        secret_access_key: &str,
        password: &str,
    ) -> Result<RepositoryState, BackupError> {
        let invalid = |e: kh_core::CoreError| BackupError::Invalid(e.to_string());
        kh_core::backup::check_secret_access_key(secret_access_key).map_err(invalid)?;
        kh_core::backup::check_password(password).map_err(invalid)?;
        let _busy = self.claim(Activity::Backup)?;
        let repo = Repo {
            target,
            secret_access_key: Zeroizing::new(secret_access_key.to_owned()),
            password: Zeroizing::new(password.to_owned()),
        };
        let state = match self.runner.run(&repo, &ResticCommand::Init).await {
            Ok(_) => RepositoryState::Created,
            Err(BackupError::RepositoryExists) => {
                self.runner.run(&repo, &ResticCommand::CheckAccess).await?;
                RepositoryState::Existing
            }
            Err(e) => return Err(e),
        };
        let now = self.now();
        for (name, value) in [
            (SECRET_KEY_NAME, &repo.secret_access_key),
            (PASSWORD_NAME, &repo.password),
        ] {
            let sealed = self.key.seal(BACKUP_SCOPE, name, value.as_bytes())?;
            self.store.put_secret(BACKUP_SCOPE, name, &sealed, now)?;
        }
        let json =
            serde_json::to_string(&repo.target).map_err(|e| BackupError::Invalid(e.to_string()))?;
        self.store.set_setting(TARGET_SETTING, &json)?;
        Ok(state)
    }

    /// Forgets the target and its secrets. The bucket is left as it is.
    pub fn remove_target(self: &Arc<Self>) -> Result<(), BackupError> {
        let _busy = self.claim(Activity::Backup)?;
        self.store.delete_setting(TARGET_SETTING)?;
        self.store.delete_secret(BACKUP_SCOPE, SECRET_KEY_NAME)?;
        self.store.delete_secret(BACKUP_SCOPE, PASSWORD_NAME)?;
        Ok(())
    }

    /// Snapshots in the repository, newest first.
    pub async fn snapshots(&self) -> Result<Vec<Snapshot>, BackupError> {
        let repo = self.repo()?;
        let out = self.runner.run(&repo, &ResticCommand::Snapshots).await?;
        let mut list = parse_snapshots(&out)?;
        list.reverse();
        Ok(list)
    }

    /// Starts a backup in the background and returns its run id.
    pub fn start(self: &Arc<Self>, trigger: BackupTrigger) -> Result<i64, BackupError> {
        let (busy, repo, id) = self.begin(trigger)?;
        let this = self.clone();
        tokio::spawn(async move {
            this.finish(busy, repo, id).await;
        });
        Ok(id)
    }

    /// Runs a backup to the end. Returns the run id.
    pub async fn run_now(self: &Arc<Self>, trigger: BackupTrigger) -> Result<i64, BackupError> {
        let (busy, repo, id) = self.begin(trigger)?;
        self.finish(busy, repo, id).await;
        Ok(id)
    }

    fn begin(self: &Arc<Self>, trigger: BackupTrigger) -> Result<(Busy, Repo, i64), BackupError> {
        let busy = self.claim(Activity::Backup)?;
        let repo = self.repo()?;
        let id = self.store.start_backup_run(trigger, self.now())?;
        Ok((busy, repo, id))
    }

    async fn finish(&self, busy: Busy, repo: Repo, id: i64) {
        // A restic that was killed leaves its lock, which could stop this
        // backup or the clean-up after it.
        self.unlock(&repo).await;
        let mut problems = Vec::new();
        let outcome = match self.backup_once(&repo, &mut problems).await {
            Ok(s) => BackupOutcome::Succeeded {
                snapshot_id: s.snapshot_id,
                bytes_added: s.bytes_added,
                files: s.files,
            },
            Err(e) => BackupOutcome::Failed(e.to_string()),
        };
        let stored = matches!(outcome, BackupOutcome::Succeeded { .. });
        if stored {
            problems.extend(self.backup_volumes(&repo, id).await);
        }
        if let Err(e) = self.record(id, &outcome, &problems, self.now()) {
            tracing::error!(error = %e, run = id, "could not record the backup result");
        }
        // Old snapshots go only after a new one is safely stored.
        if stored {
            if !problems.is_empty() {
                self.unlock(&repo).await;
            }
            let retention = self.schedule().map(|s| s.retention).unwrap_or_default();
            if let Err(e) = self
                .runner
                .run(&repo, &ResticCommand::Forget(retention))
                .await
            {
                tracing::warn!(error = %e, "removing old backup snapshots failed");
            }
        }
        drop(busy);
    }

    async fn unlock(&self, repo: &Repo) {
        if let Err(e) = self.runner.run(repo, &ResticCommand::Unlock).await {
            tracing::warn!(error = %e, "removing stale locks failed");
        }
    }

    /// `problems` name what is missing in a backup that succeeded. The
    /// rest is safe, but the owner has to know.
    fn record(
        &self,
        id: i64,
        outcome: &BackupOutcome,
        problems: &[String],
        now: i64,
    ) -> Result<(), BackupError> {
        self.store.finish_backup_run(id, outcome, now)?;
        match outcome {
            BackupOutcome::Succeeded { snapshot_id, .. } => {
                let problems = problems.join("; ");
                self.store
                    .audit("system", "backup.succeeded", &snapshot_id[..8], &problems)?;
                if problems.is_empty() {
                    self.store
                        .resolve_alert(ALERT_KEY, "a backup succeeded", now)?;
                } else {
                    self.alert(&format!("The last backup is not complete: {problems}"), now)?;
                }
            }
            BackupOutcome::Failed(msg) => {
                self.store.audit("system", "backup.failed", "", msg)?;
                self.alert(&format!("The last backup failed: {msg}"), now)?;
            }
        }
        Ok(())
    }

    fn alert(&self, message: &str, now: i64) -> Result<(), BackupError> {
        self.store
            .open_alert(ALERT_KEY, "backup_failed", "Backups", message, now)?;
        Ok(())
    }

    /// Stages the files, uploads them and returns restic's summary.
    /// Databases that could not be dumped are added to `problems`.
    async fn backup_once(
        &self,
        repo: &Repo,
        problems: &mut Vec<String>,
    ) -> Result<Summary, BackupError> {
        private_dir(&self.staging_root)?;
        let dir = self.staging_root.join("panel");
        if dir.exists() {
            std::fs::remove_dir_all(&dir).map_err(io)?;
        }
        private_dir(&dir)?;
        let staging = Staging(dir.clone());

        let store = self.store.clone();
        let db = dir.join(STATE_FILE);
        tokio::task::spawn_blocking(move || store.copy_database_to(&db))
            .await
            .map_err(|e| BackupError::Io(e.to_string()))??;
        let mut key_text = self.key.to_hex();
        key_text.push('\n');
        private_file(&dir.join(KEY_FILE), key_text.as_bytes())?;
        let manifest = Manifest {
            format: Manifest::FORMAT,
            keelhost_version: env!("CARGO_PKG_VERSION").to_owned(),
            created_at: self.now(),
            master_key_id: self.key.id_hex(),
        };
        let json =
            serde_json::to_vec_pretty(&manifest).map_err(|e| BackupError::Io(e.to_string()))?;
        private_file(&dir.join(MANIFEST_FILE), &json)?;
        if let Some(databases) = self.databases.get() {
            let dumps = dir.join(DATABASES_DIR);
            private_dir(&dumps)?;
            let missing = databases.dump_all(&dumps).await;
            problems.extend(missing.iter().map(|m| format!("no dump of {m}")));
        }

        let out = self
            .runner
            .run(repo, &ResticCommand::Backup { dir: dir.clone() })
            .await?;
        drop(staging);
        parse_summary(&out)
    }

    /// Whether the schedule wants a backup now.
    pub fn due(&self, now: i64) -> Result<bool, BackupError> {
        if !self.schedule()?.enabled || self.target()?.is_none() || self.activity().is_some() {
            return Ok(false);
        }
        if let Some(last) = self.store.last_backup_run()?
            && last.state == "failed"
            && last.finished_at.unwrap_or(last.started_at) + RETRY_SECS > now
        {
            return Ok(false);
        }
        Ok(match self.store.last_successful_backup()? {
            Some(ok) => ok.finished_at.unwrap_or(ok.started_at) + INTERVAL_SECS <= now,
            None => true,
        })
    }

    /// Runs scheduled backups until `stop` resolves.
    pub async fn run_schedule(self: Arc<Self>, stop: impl Future<Output = ()>) {
        tokio::pin!(stop);
        loop {
            tokio::select! {
                () = &mut stop => break,
                () = tokio::time::sleep(CHECK_EVERY) => {}
            }
            match self.due(self.now()) {
                Ok(true) => {
                    // Shutting down stops restic (killed on drop); the run is
                    // marked failed by `recover` at the next start.
                    tokio::select! {
                        () = &mut stop => break,
                        r = self.run_now(BackupTrigger::Schedule) => {
                            if let Err(e) = r {
                                tracing::warn!(error = %e, "scheduled backup did not start");
                            }
                        }
                    }
                }
                Ok(false) => {}
                Err(e) => tracing::warn!(error = %e, "checking the backup schedule failed"),
            }
        }
    }
}
