//! The files in the apps' volumes: into a backup and back (ADR-0023).
//!
//! Each volume is a snapshot of its own that holds one archive. The helper
//! reads and writes it, restic stores it, and the panel passes it on.

use std::sync::Arc;

use kh_protocol::{AppName, LeftOut, VolumeInfo, VolumeKind};
use kh_store::backups::VolumeBackup;
use tokio::sync::mpsc::channel;

use super::{
    Activity, BackupError, Backups, Busy, Repo, ResticCommand, Snapshot, Summary, is_snapshot_id,
    parse_snapshots, parse_summary,
};
use crate::HelperError;
use crate::volumes::{Exported, ImportError, Imported, PIECES, VolumeTransfer};

/// The one file in a volume's snapshot.
pub fn volume_file(app: &AppName) -> String {
    format!("{}.tar", app.as_str())
}

impl Snapshot {
    /// Whose volume it holds. The path came from the bucket, so it is
    /// checked like any other input.
    pub fn volume_app(&self) -> Option<AppName> {
        let [path] = self.paths.as_slice() else {
            return None;
        };
        let name = path.strip_prefix('/')?.strip_suffix(".tar")?;
        AppName::parse(name).ok()
    }
}

/// A restore that failed.
#[derive(Debug)]
pub struct RestoreFailure {
    pub error: BackupError,
    /// The helper had begun. With `delete_first` the old files are gone;
    /// without it they are untouched in any case.
    pub begun: bool,
}

/// Says which files are missing in a backup of a volume.
fn describe(left_out: &LeftOut) -> Option<String> {
    let more = left_out
        .count
        .saturating_sub(u64::try_from(left_out.first.len()).unwrap_or(u64::MAX));
    match (left_out.count, left_out.first.join(", ")) {
        (0, _) => None,
        (n, names) if more == 0 => Some(format!("left out {n}: {names}")),
        (n, names) => Some(format!("left out {n}: {names} and {more} more")),
    }
}

fn number(n: u64) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

impl Backups {
    /// Backs up every volume on this server, one after the other. Returns
    /// what is missing, one line for each volume with a problem.
    pub(super) async fn backup_volumes(&self, repo: &Repo, run: i64) -> Vec<String> {
        let Some(volumes) = self.volumes.get() else {
            return Vec::new();
        };
        let found = match volumes.volumes().await {
            Ok(found) => found,
            Err(e) => return vec![format!("no app files: {e}")],
        };
        let mut problems = Vec::new();
        if found.truncated {
            let most = found.list.len();
            problems.push(format!("only the first {most} volumes are included"));
        }
        for volume in found.list.iter().filter(|v| v.kind == VolumeKind::App) {
            let app = volume.app.as_str();
            let row = self.backup_volume(repo, &**volumes, volume).await;
            if let Some(note) = &row.note {
                tracing::warn!(app, note, "a volume is not completely backed up");
                problems.push(match row.snapshot_id {
                    Some(_) => format!("files of {app}: {note}"),
                    None => format!("no files of {app}: {note}"),
                });
            }
            if let Err(e) = self.store.add_volume_backup(run, &row) {
                tracing::error!(app, error = %e, "could not record a volume backup");
            }
        }
        problems
    }

    async fn backup_volume(
        &self,
        repo: &Repo,
        volumes: &dyn VolumeTransfer,
        volume: &VolumeInfo,
    ) -> VolumeBackup {
        let app = volume.app.as_str().to_owned();
        let saved = if volume.mounted {
            self.save_volume(repo, volumes, &volume.app).await
        } else {
            Err(BackupError::Invalid("its volume is not mounted".into()))
        };
        match saved {
            Ok((exported, summary)) => VolumeBackup {
                app,
                snapshot_id: Some(summary.snapshot_id),
                files: number(exported.files),
                bytes: number(exported.bytes),
                bytes_added: number(summary.bytes_added),
                consistent: exported.consistent,
                note: describe(&exported.left_out),
            },
            Err(e) => VolumeBackup {
                app,
                note: Some(e.to_string()),
                ..VolumeBackup::default()
            },
        }
    }

    async fn save_volume(
        &self,
        repo: &Repo,
        volumes: &dyn VolumeTransfer,
        app: &AppName,
    ) -> Result<(Exported, Summary), BackupError> {
        let save = ResticCommand::SaveVolume { app: app.clone() };
        let (send, receive) = channel(PIECES);
        let (exported, saved) = tokio::join!(
            volumes.export(app, send),
            self.runner.feed(repo, &save, receive)
        );
        match (exported, saved) {
            (Ok(exported), Ok(out)) => Ok((exported, parse_summary(&out)?)),
            // The side that failed first has the reason.
            (Err(HelperError::Interrupted), Err(e)) | (Ok(_), Err(e)) => Err(e),
            (Err(e), _) => Err(e.into()),
        }
    }

    /// Volume snapshots in the repository, newest first. The bucket may
    /// hold those of apps that are gone, or of another server before this.
    pub async fn volume_snapshots(&self) -> Result<Vec<Snapshot>, BackupError> {
        self.list_volume_snapshots(&self.repo()?).await
    }

    async fn list_volume_snapshots(&self, repo: &Repo) -> Result<Vec<Snapshot>, BackupError> {
        let out = self
            .runner
            .run(repo, &ResticCommand::VolumeSnapshots)
            .await?;
        let mut list = parse_snapshots(&out)?;
        list.retain(|s| s.volume_app().is_some());
        list.reverse();
        Ok(list)
    }

    /// Holds off backups until the returned value is dropped.
    pub fn begin_restore(self: &Arc<Self>) -> Result<VolumeRestore, BackupError> {
        let busy = self.claim(Activity::Restore)?;
        let volumes = self.volumes.get().cloned();
        Ok(VolumeRestore {
            repo: self.repo()?,
            volumes: volumes.ok_or(BackupError::NotConfigured)?,
            busy,
        })
    }
}

/// Puts one app's files back. The caller stops the app in between.
pub struct VolumeRestore {
    repo: Repo,
    volumes: Arc<dyn VolumeTransfer>,
    busy: Busy,
}

impl std::fmt::Debug for VolumeRestore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VolumeRestore").finish_non_exhaustive()
    }
}

impl VolumeRestore {
    /// Makes sure that the bucket has this snapshot and that it holds a
    /// volume of `app`, before anything on the server changes.
    pub async fn check(&self, app: &AppName, snapshot: &str) -> Result<(), BackupError> {
        let list = self.busy.0.list_volume_snapshots(&self.repo).await?;
        let found = list.iter().find(|s| s.id == snapshot);
        if is_snapshot_id(snapshot) && found.and_then(Snapshot::volume_app).as_ref() == Some(app) {
            return Ok(());
        }
        Err(BackupError::Invalid(format!(
            "the bucket has no such backup of {}",
            app.as_str()
        )))
    }

    /// Replaces the volume's files with those in the snapshot.
    pub async fn run(
        &self,
        app: &AppName,
        snapshot: &str,
        delete_first: bool,
    ) -> Result<Imported, RestoreFailure> {
        let load = ResticCommand::LoadVolume {
            snapshot: snapshot.to_owned(),
            app: app.clone(),
        };
        let (send, receive) = channel(PIECES);
        let runner = &self.busy.0.runner;
        let (imported, loaded) = tokio::join!(
            self.volumes.import(app, delete_first, receive),
            runner.pour(&self.repo, &load, send)
        );
        match (imported, loaded) {
            (Ok(imported), _) => Ok(imported),
            // The side that failed first has the reason.
            (
                Err(ImportError {
                    error: HelperError::Interrupted,
                    begun,
                }),
                Err(error),
            ) => Err(RestoreFailure { error, begun }),
            (Err(ImportError { error, begun }), _) => Err(RestoreFailure {
                error: error.into(),
                begun,
            }),
        }
    }
}

#[cfg(test)]
mod tests;
