//! Backup runs, and a consistent copy of `state.db` for them to upload.

use std::path::Path;

use rusqlite::OptionalExtension;
use serde::Serialize;

use crate::{Result, Store, StoreError};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BackupTrigger {
    Manual,
    Schedule,
}

impl BackupTrigger {
    fn as_str(self) -> &'static str {
        match self {
            BackupTrigger::Manual => "manual",
            BackupTrigger::Schedule => "schedule",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BackupRun {
    pub id: i64,
    /// `manual` or `schedule`.
    pub trigger: String,
    /// `running`, `succeeded` or `failed`.
    pub state: String,
    pub started_at: i64,
    pub finished_at: Option<i64>,
    pub snapshot_id: Option<String>,
    pub bytes_added: Option<i64>,
    pub files: Option<i64>,
    pub error: Option<String>,
}

/// What a finished backup reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackupOutcome {
    Succeeded {
        snapshot_id: String,
        bytes_added: u64,
        files: u64,
    },
    Failed(String),
}

/// How one app's volume fared in a backup (ADR-0023).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct VolumeBackup {
    pub app: String,
    /// `None` if it could not be backed up; `note` says why.
    pub snapshot_id: Option<String>,
    pub files: i64,
    pub bytes: i64,
    pub bytes_added: i64,
    /// Nothing could write to the volume while it was read.
    pub consistent: bool,
    /// What went wrong, or which files were left out.
    pub note: Option<String>,
}

const COLUMNS: &str =
    "id, trigger, state, started_at, finished_at, snapshot_id, bytes_added, files, error";

fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<BackupRun> {
    Ok(BackupRun {
        id: r.get(0)?,
        trigger: r.get(1)?,
        state: r.get(2)?,
        started_at: r.get(3)?,
        finished_at: r.get(4)?,
        snapshot_id: r.get(5)?,
        bytes_added: r.get(6)?,
        files: r.get(7)?,
        error: r.get(8)?,
    })
}

/// Cuts an error to what the table accepts, on a character boundary.
fn clip(msg: &str) -> String {
    let mut end = msg.len().min(4000);
    while !msg.is_char_boundary(end) {
        end -= 1;
    }
    msg[..end].to_owned()
}

impl Store {
    pub fn start_backup_run(&self, trigger: BackupTrigger, now: i64) -> Result<i64> {
        let conn = self.conn();
        conn.execute(
            "INSERT INTO backup_runs (trigger, state, started_at) VALUES (?1, 'running', ?2)",
            (trigger.as_str(), now),
        )?;
        Ok(conn.last_insert_rowid())
    }

    pub fn finish_backup_run(&self, id: i64, outcome: &BackupOutcome, now: i64) -> Result<()> {
        let changed = match outcome {
            BackupOutcome::Succeeded {
                snapshot_id,
                bytes_added,
                files,
            } => self.conn().execute(
                "UPDATE backup_runs SET state = 'succeeded', finished_at = ?2, snapshot_id = ?3,
                     bytes_added = ?4, files = ?5
                 WHERE id = ?1 AND state = 'running'",
                (
                    id,
                    now,
                    snapshot_id,
                    i64::try_from(*bytes_added).unwrap_or(i64::MAX),
                    i64::try_from(*files).unwrap_or(i64::MAX),
                ),
            )?,
            BackupOutcome::Failed(msg) => self.conn().execute(
                "UPDATE backup_runs SET state = 'failed', finished_at = ?2, error = ?3
                 WHERE id = ?1 AND state = 'running'",
                (id, now, clip(msg)),
            )?,
        };
        if changed == 1 {
            Ok(())
        } else {
            Err(StoreError::NotFound(format!("running backup {id}")))
        }
    }

    /// Marks runs left `running` by a previous process as failed. Called
    /// once at startup, before any new run.
    pub fn fail_interrupted_backups(&self, now: i64) -> Result<usize> {
        Ok(self.conn().execute(
            "UPDATE backup_runs SET state = 'failed', finished_at = ?1,
                 error = 'the panel stopped while this backup was running'
             WHERE state = 'running'",
            [now],
        )?)
    }

    /// Adds the result for one volume to a backup that still runs.
    pub fn add_volume_backup(&self, run: i64, v: &VolumeBackup) -> Result<()> {
        self.conn().execute(
            "INSERT INTO backup_volumes
                 (run_id, app_slug, snapshot_id, files, bytes, bytes_added, consistent, note)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            (
                run,
                &v.app,
                &v.snapshot_id,
                v.files,
                v.bytes,
                v.bytes_added,
                v.consistent,
                v.note.as_deref().map(clip),
            ),
        )?;
        Ok(())
    }

    /// The volumes in one backup, by app.
    pub fn volume_backups(&self, run: i64) -> Result<Vec<VolumeBackup>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT app_slug, snapshot_id, files, bytes, bytes_added, consistent, note
             FROM backup_volumes WHERE run_id = ?1 ORDER BY app_slug",
        )?;
        let rows = stmt.query_map([run], |r| {
            Ok(VolumeBackup {
                app: r.get(0)?,
                snapshot_id: r.get(1)?,
                files: r.get(2)?,
                bytes: r.get(3)?,
                bytes_added: r.get(4)?,
                consistent: r.get(5)?,
                note: r.get(6)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Newest first.
    pub fn backup_runs(&self, limit: u32) -> Result<Vec<BackupRun>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(&format!(
            "SELECT {COLUMNS} FROM backup_runs ORDER BY id DESC LIMIT ?1"
        ))?;
        let rows = stmt.query_map([limit], row)?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// The newest run, whatever its state.
    pub fn last_backup_run(&self) -> Result<Option<BackupRun>> {
        Ok(self
            .conn()
            .query_row(
                &format!("SELECT {COLUMNS} FROM backup_runs ORDER BY id DESC LIMIT 1"),
                [],
                row,
            )
            .optional()?)
    }

    pub fn last_successful_backup(&self) -> Result<Option<BackupRun>> {
        Ok(self
            .conn()
            .query_row(
                &format!(
                    "SELECT {COLUMNS} FROM backup_runs WHERE state = 'succeeded'
                     ORDER BY id DESC LIMIT 1"
                ),
                [],
                row,
            )
            .optional()?)
    }

    /// Writes a consistent copy of the whole database to `dest`, which
    /// must not exist yet. Safe while the panel keeps writing: SQLite
    /// copies one read transaction.
    pub fn copy_database_to(&self, dest: &Path) -> Result<()> {
        let dest = dest
            .to_str()
            .ok_or_else(|| StoreError::NotFound("a UTF-8 destination path".into()))?;
        self.conn().execute("VACUUM INTO ?1", [dest])?;
        Ok(())
    }

    /// `PRAGMA integrity_check` and the foreign key check, for a restored
    /// copy. Returns the problems found (empty when the copy is sound).
    pub fn integrity_problems(&self) -> Result<Vec<String>> {
        let conn = self.conn();
        let mut problems: Vec<String> = {
            let mut stmt = conn.prepare("PRAGMA integrity_check")?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
            rows.collect::<std::result::Result<Vec<_>, _>>()?
                .into_iter()
                .filter(|m| m != "ok")
                .collect()
        };
        let mut stmt = conn.prepare("PRAGMA foreign_key_check")?;
        let fk = stmt.query_map([], |r| r.get::<_, String>(0))?;
        for table in fk {
            problems.push(format!("foreign key problem in {}", table?));
        }
        Ok(problems)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SNAP: &str = "6ed96590c45c95c2df16716e3b04b3af9e7b5d89d1490715eae39db3422920b5";

    #[test]
    fn runs_move_from_running_to_a_final_state_once() {
        let s = Store::open_in_memory().unwrap();
        let a = s.start_backup_run(BackupTrigger::Schedule, 10).unwrap();
        let ok = BackupOutcome::Succeeded {
            snapshot_id: SNAP.into(),
            bytes_added: 710,
            files: 3,
        };
        s.finish_backup_run(a, &ok, 20).unwrap();
        assert!(s.finish_backup_run(a, &ok, 21).is_err());
        let b = s.start_backup_run(BackupTrigger::Manual, 30).unwrap();
        s.finish_backup_run(b, &BackupOutcome::Failed("é".repeat(3000)), 40)
            .unwrap();
        let runs = s.backup_runs(10).unwrap();
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0].state, "failed");
        assert!(runs[0].error.as_ref().unwrap().len() <= 4000);
        assert_eq!(s.last_successful_backup().unwrap().unwrap().id, a);
        assert_eq!(s.last_backup_run().unwrap().unwrap().id, b);
        assert_eq!(runs[1].snapshot_id.as_deref(), Some(SNAP));
    }

    #[test]
    fn a_backup_remembers_its_volumes() {
        let s = Store::open_in_memory().unwrap();
        let run = s.start_backup_run(BackupTrigger::Schedule, 10).unwrap();
        let shop = VolumeBackup {
            app: "shop".into(),
            note: Some("é".repeat(3000)),
            ..VolumeBackup::default()
        };
        let blog = VolumeBackup {
            app: "blog".into(),
            snapshot_id: Some(SNAP.into()),
            files: 2,
            bytes: 300,
            bytes_added: 20,
            consistent: true,
            note: None,
        };
        s.add_volume_backup(run, &shop).unwrap();
        s.add_volume_backup(run, &blog).unwrap();
        assert!(s.add_volume_backup(run, &blog).is_err(), "once per backup");
        assert!(s.add_volume_backup(run + 1, &blog).is_err(), "no such run");
        let all = s.volume_backups(run).unwrap();
        assert_eq!(all[0], blog);
        assert_eq!((all[1].app.as_str(), &all[1].snapshot_id), ("shop", &None));
        assert!(all[1].note.as_ref().unwrap().len() <= 4000);
        assert!(s.volume_backups(run + 1).unwrap().is_empty());
    }

    #[test]
    fn interrupted_runs_are_failed_at_startup() {
        let s = Store::open_in_memory().unwrap();
        let a = s.start_backup_run(BackupTrigger::Manual, 10).unwrap();
        assert_eq!(s.fail_interrupted_backups(50).unwrap(), 1);
        let run = s.last_backup_run().unwrap().unwrap();
        assert_eq!((run.id, run.state.as_str()), (a, "failed"));
        assert!(s.last_successful_backup().unwrap().is_none());
    }

    #[test]
    fn a_copy_opens_and_checks_clean() {
        let dir = tempfile::tempdir().unwrap();
        let s = Store::open(&dir.path().join("state.db")).unwrap();
        s.set_setting("k", "v").unwrap();
        let copy = dir.path().join("copy.db");
        s.copy_database_to(&copy).unwrap();
        // The destination must be new.
        assert!(s.copy_database_to(&copy).is_err());
        let restored = Store::open(&copy).unwrap();
        assert_eq!(restored.setting("k").unwrap().as_deref(), Some("v"));
        assert!(restored.integrity_problems().unwrap().is_empty());
    }
}
