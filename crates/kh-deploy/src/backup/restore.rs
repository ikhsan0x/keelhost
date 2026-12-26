//! Restoring the panel from a snapshot. Used by `keel restore`, run as
//! root while the panel is stopped:
//!
//! 1. [`fetch`] downloads one snapshot into a private directory;
//! 2. [`verify`] checks it: the manifest, the master key against the
//!    manifest, and the database (integrity, and that the key opens the
//!    secrets sealed in it);
//! 3. [`install`] moves the current database aside and puts the restored
//!    one in its place, owned by the panel's user.
//!
//! Writing the master key into the systemd credential is left to `keel`,
//! which runs `systemd-creds`.

use std::path::{Path, PathBuf};

use kh_secrets::MasterKey;
use kh_store::Store;

use super::{
    BACKUP_SCOPE, BackupError, DATABASES_DIR, KEY_FILE, MANIFEST_FILE, Manifest, PASSWORD_NAME,
    Repo, ResticCommand, ResticRunner, STATE_FILE, Snapshot, is_snapshot_id, parse_snapshots,
};

fn io(e: std::io::Error) -> BackupError {
    BackupError::Io(e.to_string())
}

/// Picks a snapshot: `latest`, a full id, or an unambiguous prefix of at
/// least 8 characters. `list` is oldest first, as restic prints it.
pub fn select<'a>(list: &'a [Snapshot], wanted: &str) -> Result<&'a Snapshot, BackupError> {
    if wanted == "latest" {
        return list.last().ok_or_else(|| {
            BackupError::Invalid("the repository has no Keelhost snapshots".into())
        });
    }
    let hex = wanted
        .bytes()
        .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase());
    if !hex || !(8..=64).contains(&wanted.len()) {
        return Err(BackupError::Invalid(format!(
            "{wanted:?} is not a snapshot id; use `latest` or at least 8 characters of an id"
        )));
    }
    let mut hits = list.iter().filter(|s| s.id.starts_with(wanted));
    match (hits.next(), hits.next()) {
        (Some(s), None) => Ok(s),
        (None, _) => Err(BackupError::Invalid(format!("no snapshot {wanted}"))),
        (Some(_), Some(_)) => Err(BackupError::Invalid(format!(
            "{wanted} matches more than one snapshot; give more characters"
        ))),
    }
}

/// The staged directory a snapshot holds, relative to a restore target.
/// The path came from the repository, so it is checked like any other
/// input: absolute, plain names only.
pub fn snapshot_dir(snapshot: &Snapshot) -> Result<PathBuf, BackupError> {
    let bad = || BackupError::Invalid("the snapshot does not look like a Keelhost backup".into());
    let [path] = snapshot.paths.as_slice() else {
        return Err(bad());
    };
    let rel = path.strip_prefix('/').ok_or_else(bad)?;
    let ok = rel.split('/').all(|seg| {
        !seg.is_empty()
            && seg != "."
            && seg != ".."
            && seg
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    });
    if ok {
        Ok(PathBuf::from(rel))
    } else {
        Err(bad())
    }
}

/// Lists the repository's snapshots, oldest first.
pub async fn list(runner: &dyn ResticRunner, repo: &Repo) -> Result<Vec<Snapshot>, BackupError> {
    let out = runner.run(repo, &ResticCommand::Snapshots).await?;
    parse_snapshots(&out)
}

/// Downloads `wanted` into `into` (an empty private directory) and
/// returns the directory holding its files, with the snapshot.
pub async fn fetch(
    runner: &dyn ResticRunner,
    repo: &Repo,
    wanted: &str,
    into: &Path,
) -> Result<(PathBuf, Snapshot), BackupError> {
    let all = list(runner, repo).await?;
    let snap = select(&all, wanted)?.clone();
    let rel = snapshot_dir(&snap)?;
    if !is_snapshot_id(&snap.id) {
        return Err(BackupError::Invalid("unexpected snapshot id".into()));
    }
    runner
        .run(
            repo,
            &ResticCommand::Restore {
                snapshot: snap.id.clone(),
                target: into.to_path_buf(),
            },
        )
        .await?;
    let dir = into.join(rel);
    let meta = std::fs::symlink_metadata(&dir).map_err(io)?;
    if !meta.is_dir() {
        return Err(BackupError::Invalid(
            "the restored snapshot has no backup directory".into(),
        ));
    }
    Ok((dir, snap))
}

/// Reads a regular file (not a link) of at most `max` bytes.
fn read_small(path: &Path, max: u64) -> Result<Vec<u8>, BackupError> {
    let meta = std::fs::symlink_metadata(path)
        .map_err(|e| BackupError::Invalid(format!("{} is missing: {e}", path.display())))?;
    if !meta.is_file() || meta.len() > max {
        return Err(BackupError::Invalid(format!(
            "{} is not a plain file of the expected size",
            path.display()
        )));
    }
    std::fs::read(path).map_err(io)
}

/// A checked snapshot, ready to install.
pub struct Verified {
    pub dir: PathBuf,
    pub manifest: Manifest,
    pub key: MasterKey,
}

impl std::fmt::Debug for Verified {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Verified")
            .field("dir", &self.dir)
            .field("manifest", &self.manifest)
            .finish_non_exhaustive()
    }
}

/// Checks a restored backup directory before anything is replaced.
pub fn verify(dir: &Path) -> Result<Verified, BackupError> {
    let manifest: Manifest =
        serde_json::from_slice(&read_small(&dir.join(MANIFEST_FILE), 64 * 1024)?)
            .map_err(|e| BackupError::Invalid(format!("the manifest is not valid: {e}")))?;
    if manifest.format != Manifest::FORMAT {
        return Err(BackupError::Invalid(format!(
            "backup format {} is not supported by this version",
            manifest.format
        )));
    }
    let key_bytes = zeroize::Zeroizing::new(read_small(&dir.join(KEY_FILE), 1024)?);
    let key_text = std::str::from_utf8(&key_bytes)
        .map_err(|_| BackupError::Invalid("the master key file is not text".into()))?;
    let key = MasterKey::from_hex(key_text)?;
    if key.id_hex() != manifest.master_key_id {
        return Err(BackupError::Invalid(
            "the master key does not match the manifest".into(),
        ));
    }
    let db = dir.join(STATE_FILE);
    let meta = std::fs::symlink_metadata(&db).map_err(io)?;
    if !meta.is_file() {
        return Err(BackupError::Invalid("state.db is not a plain file".into()));
    }
    {
        let store = Store::open(&db)?;
        let problems = store.integrity_problems()?;
        if !problems.is_empty() {
            return Err(BackupError::Invalid(format!(
                "the database copy is damaged: {}",
                problems.join("; ")
            )));
        }
        // A backup always has the repository password sealed in it; if
        // the key opens it, the key and the database belong together.
        let sealed = store
            .secret(BACKUP_SCOPE, PASSWORD_NAME)?
            .ok_or_else(|| BackupError::Invalid("the database has no backup settings".into()))?;
        key.open(BACKUP_SCOPE, PASSWORD_NAME, &sealed)
            .map_err(|_| {
                BackupError::Invalid("the master key does not open this database".into())
            })?;
    }
    Ok(Verified {
        dir: dir.to_path_buf(),
        manifest,
        key,
    })
}

/// What [`install`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installed {
    /// Where the replaced files went (`state.db.before-restore-<time>`).
    pub moved_aside: Vec<PathBuf>,
    /// Where the database dumps of the snapshot are now, if it had any.
    pub dumps: Option<PathBuf>,
    /// How many API tokens the snapshot held. They do not come back.
    pub tokens_ended: usize,
}

/// Replaces `state_dir/state.db` with the verified copy. The current
/// database and its WAL files are renamed, not deleted. The new file gets
/// the state directory's owner and mode 0600. API tokens are left out: one
/// that was revoked after the backup would work again.
pub fn install(verified: &Verified, state_dir: &Path, now: i64) -> Result<Installed, BackupError> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let owner = std::fs::metadata(state_dir).map_err(io)?;
    // Closing the database also writes its log back into the one file.
    let tokens_ended = Store::open(&verified.dir.join(STATE_FILE))?.delete_api_tokens()?;
    let mut moved_aside = Vec::new();
    for name in [STATE_FILE, "state.db-wal", "state.db-shm"] {
        let current = state_dir.join(name);
        if std::fs::symlink_metadata(&current).is_ok() {
            let aside = state_dir.join(format!("{name}.before-restore-{now}"));
            std::fs::rename(&current, &aside).map_err(io)?;
            moved_aside.push(aside);
        }
    }
    let temp = state_dir.join(format!("{STATE_FILE}.restoring-{now}"));
    {
        let mut src = std::fs::File::open(verified.dir.join(STATE_FILE)).map_err(io)?;
        let mut dst = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temp)
            .map_err(io)?;
        std::io::copy(&mut src, &mut dst).map_err(io)?;
        dst.sync_all().map_err(io)?;
    }
    std::os::unix::fs::chown(&temp, Some(owner.uid()), Some(owner.gid())).map_err(io)?;
    std::fs::rename(&temp, state_dir.join(STATE_FILE)).map_err(io)?;
    let dumps = keep_dumps(
        &verified.dir,
        &state_dir.join(format!("restored-databases-{now}")),
    )?;
    Ok(Installed {
        moved_aside,
        dumps,
        tokens_ended,
    })
}

/// Copies the snapshot's database dumps to `dest`, which only root can
/// enter. Loading them is left to the owner: the databases they belong to
/// do not exist on this server yet.
fn keep_dumps(dir: &Path, dest: &Path) -> Result<Option<PathBuf>, BackupError> {
    let entries = match std::fs::read_dir(dir.join(DATABASES_DIR)) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(io(e)),
    };
    let mut any = false;
    for entry in entries {
        let entry = entry.map_err(io)?;
        if !entry.file_type().map_err(io)?.is_file() {
            continue;
        }
        if !any {
            super::private_dir(dest)?;
            any = true;
        }
        std::fs::copy(entry.path(), dest.join(entry.file_name())).map_err(io)?;
    }
    Ok(any.then(|| dest.to_path_buf()))
}
