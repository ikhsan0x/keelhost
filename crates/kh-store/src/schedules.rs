//! Scheduled tasks and the history of their runs (ADR-0018).

use rusqlite::{OptionalExtension, Row};

use crate::apps::is_unique_violation;
use crate::{Result, Store, StoreError};

/// Finished runs kept per schedule.
pub const KEEP_RUNS: u32 = 30;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduleRow {
    pub id: i64,
    pub app_slug: String,
    pub name: String,
    pub cron: String,
    /// The program and its arguments.
    pub command: Vec<String>,
    pub timeout_secs: u32,
    pub enabled: bool,
    /// `None` while disabled.
    pub next_run_at: Option<i64>,
}

/// The fields an owner sets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScheduleSettings<'a> {
    pub name: &'a str,
    pub cron: &'a str,
    pub command: &'a [String],
    pub timeout_secs: u32,
    /// `None` disables the schedule.
    pub next_run_at: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunTrigger {
    Manual,
    Schedule,
}

impl RunTrigger {
    pub fn as_str(self) -> &'static str {
        match self {
            RunTrigger::Manual => "manual",
            RunTrigger::Schedule => "schedule",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunRow {
    pub id: i64,
    pub schedule_id: i64,
    /// `manual` or `schedule`.
    pub trigger: String,
    /// `running`, `succeeded` or `failed`.
    pub state: String,
    pub started_at: i64,
    pub finished_at: Option<i64>,
    pub exit_code: Option<i32>,
    pub error: Option<String>,
}

/// How a run ended. No `error` means it succeeded.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RunEnd<'a> {
    pub exit_code: Option<i32>,
    pub error: Option<&'a str>,
    pub output_json: Option<&'a str>,
}

const SCHEDULE_COLS: &str =
    "id, app_slug, name, cron, command_json, timeout_secs, enabled, next_run_at";
const RUN_COLS: &str = "id, schedule_id, trigger, state, started_at, finished_at, exit_code, error";

fn schedule(r: &Row<'_>) -> rusqlite::Result<ScheduleRow> {
    let command: String = r.get(4)?;
    Ok(ScheduleRow {
        id: r.get(0)?,
        app_slug: r.get(1)?,
        name: r.get(2)?,
        cron: r.get(3)?,
        command: serde_json::from_str(&command).map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(4, rusqlite::types::Type::Text, Box::new(e))
        })?,
        timeout_secs: r.get(5)?,
        enabled: r.get(6)?,
        next_run_at: r.get(7)?,
    })
}

fn run(r: &Row<'_>) -> rusqlite::Result<RunRow> {
    Ok(RunRow {
        id: r.get(0)?,
        schedule_id: r.get(1)?,
        trigger: r.get(2)?,
        state: r.get(3)?,
        started_at: r.get(4)?,
        finished_at: r.get(5)?,
        exit_code: r.get(6)?,
        error: r.get(7)?,
    })
}

fn name_taken(e: rusqlite::Error, name: &str) -> StoreError {
    if is_unique_violation(&e) {
        StoreError::AlreadyExists(format!("a schedule named {name}"))
    } else {
        e.into()
    }
}

impl Store {
    pub fn create_schedule(&self, app: &str, new: &ScheduleSettings<'_>, now: i64) -> Result<i64> {
        let conn = self.conn();
        conn.execute(
            "INSERT INTO schedules (app_slug, name, cron, command_json, timeout_secs, enabled,
                 next_run_at, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8)",
            (
                app,
                new.name,
                new.cron,
                serde_json::to_string(new.command)?,
                new.timeout_secs,
                new.next_run_at.is_some(),
                new.next_run_at,
                now,
            ),
        )
        .map_err(|e| name_taken(e, new.name))?;
        Ok(conn.last_insert_rowid())
    }

    /// Returns false if there is no such schedule.
    pub fn update_schedule(&self, id: i64, new: &ScheduleSettings<'_>, now: i64) -> Result<bool> {
        let changed = self
            .conn()
            .execute(
                "UPDATE schedules SET name = ?2, cron = ?3, command_json = ?4, timeout_secs = ?5,
                     enabled = ?6, next_run_at = ?7, updated_at = ?8 WHERE id = ?1",
                (
                    id,
                    new.name,
                    new.cron,
                    serde_json::to_string(new.command)?,
                    new.timeout_secs,
                    new.next_run_at.is_some(),
                    new.next_run_at,
                    now,
                ),
            )
            .map_err(|e| name_taken(e, new.name))?;
        Ok(changed == 1)
    }

    /// Deletes a schedule and its history.
    pub fn delete_schedule(&self, id: i64) -> Result<bool> {
        let sql = "DELETE FROM schedules WHERE id = ?1";
        Ok(self.conn().execute(sql, [id])? == 1)
    }

    pub fn schedule(&self, id: i64) -> Result<Option<ScheduleRow>> {
        let sql = format!("SELECT {SCHEDULE_COLS} FROM schedules WHERE id = ?1");
        Ok(self.conn().query_row(&sql, [id], schedule).optional()?)
    }

    pub fn schedules(&self, app: &str) -> Result<Vec<ScheduleRow>> {
        let conn = self.conn();
        let sql = format!("SELECT {SCHEDULE_COLS} FROM schedules WHERE app_slug = ?1 ORDER BY id");
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map([app], schedule)?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Enabled schedules whose time has come, the longest overdue first.
    pub fn due_schedules(&self, now: i64) -> Result<Vec<ScheduleRow>> {
        let conn = self.conn();
        let sql = format!(
            "SELECT {SCHEDULE_COLS} FROM schedules
             WHERE enabled = 1 AND next_run_at <= ?1 ORDER BY next_run_at, id"
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map([now], schedule)?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Moves a due schedule to its next time, unless it was changed since.
    /// Returns whether it was moved.
    pub fn advance_schedule(&self, id: i64, from: Option<i64>, next: Option<i64>) -> Result<bool> {
        Ok(self.conn().execute(
            "UPDATE schedules SET next_run_at = ?3 WHERE id = ?1 AND enabled = 1 AND next_run_at IS ?2",
            (id, from, next),
        )? == 1)
    }

    /// Records the start of a run. `None` if the previous one still goes.
    pub fn start_run(
        &self,
        schedule_id: i64,
        trigger: RunTrigger,
        now: i64,
    ) -> Result<Option<i64>> {
        let conn = self.conn();
        let added = conn.execute(
            "INSERT INTO schedule_runs (schedule_id, trigger, state, started_at)
             VALUES (?1, ?2, 'running', ?3) ON CONFLICT DO NOTHING",
            (schedule_id, trigger.as_str(), now),
        )?;
        Ok((added == 1).then(|| conn.last_insert_rowid()))
    }

    /// Records the end of a run and forgets the oldest ones. Returns false
    /// if the run is gone, because its schedule or app was deleted.
    pub fn finish_run(&self, id: i64, end: &RunEnd<'_>, now: i64) -> Result<bool> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let state = if end.error.is_none() {
            "succeeded"
        } else {
            "failed"
        };
        let error = end.error.map(|e| e.chars().take(1000).collect::<String>());
        let changed = tx.execute(
            "UPDATE schedule_runs SET state = ?2, finished_at = ?3, exit_code = ?4, error = ?5,
                 output_json = ?6 WHERE id = ?1 AND state = 'running'",
            (id, state, now, end.exit_code, error, end.output_json),
        )?;
        tx.execute(
            "DELETE FROM schedule_runs WHERE state != 'running'
                 AND schedule_id = (SELECT schedule_id FROM schedule_runs WHERE id = ?1)
                 AND id NOT IN (SELECT r.id FROM schedule_runs r
                     WHERE r.schedule_id = (SELECT schedule_id FROM schedule_runs WHERE id = ?1)
                     ORDER BY r.id DESC LIMIT ?2)",
            (id, KEEP_RUNS),
        )?;
        tx.commit()?;
        Ok(changed == 1)
    }

    /// Fails runs a previous process left behind. Called once at startup.
    pub fn fail_interrupted_runs(&self, now: i64) -> Result<usize> {
        Ok(self.conn().execute(
            "UPDATE schedule_runs SET state = 'failed', finished_at = ?1,
                 error = 'the panel restarted during this run; it may have finished all the same'
             WHERE state = 'running'",
            [now],
        )?)
    }

    /// Newest first.
    pub fn runs(&self, schedule_id: i64, limit: u32) -> Result<Vec<RunRow>> {
        let conn = self.conn();
        let sql = format!(
            "SELECT {RUN_COLS} FROM schedule_runs WHERE schedule_id = ?1 ORDER BY id DESC LIMIT ?2"
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map((schedule_id, limit), run)?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// One run and its output (a JSON array of lines).
    pub fn run_output(&self, id: i64) -> Result<Option<(RunRow, Option<String>)>> {
        let sql = format!("SELECT {RUN_COLS}, output_json FROM schedule_runs WHERE id = ?1");
        Ok(self
            .conn()
            .query_row(&sql, [id], |r| Ok((run(r)?, r.get(8)?)))
            .optional()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apps::{AppLimits, NewApp};

    fn store() -> Store {
        let s = Store::open_in_memory().unwrap();
        let app = NewApp {
            slug: "blog",
            source_json: "{}",
            internal_port: 80,
            limits: AppLimits::default(),
            domains: &[],
            volume: None,
        };
        s.create_app(&app, 1).unwrap();
        s
    }

    fn add(s: &Store, name: &str, next: Option<i64>) -> Result<i64> {
        let command = ["php".to_owned(), "a b".to_owned()];
        let new = ScheduleSettings {
            name,
            cron: "* * * * *",
            command: &command,
            timeout_secs: 60,
            next_run_at: next,
        };
        s.create_schedule("blog", &new, 1)
    }

    #[test]
    fn schedules_come_due_once() {
        let s = store();
        let a = add(&s, "a", Some(100)).unwrap();
        add(&s, "off", None).unwrap();
        assert!(matches!(
            add(&s, "a", None),
            Err(StoreError::AlreadyExists(_))
        ));
        assert!(s.due_schedules(99).unwrap().is_empty());
        let due = s.due_schedules(100).unwrap();
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].command, ["php", "a b"]);
        assert!(s.advance_schedule(a, Some(100), Some(160)).unwrap());
        assert!(!s.advance_schedule(a, Some(100), Some(160)).unwrap());
        assert!(s.due_schedules(100).unwrap().is_empty());
    }

    #[test]
    fn a_deleted_schedules_number_is_not_used_again() {
        let s = store();
        let a = add(&s, "a", None).unwrap();
        assert!(s.delete_schedule(a).unwrap());
        assert!(!s.delete_schedule(a).unwrap());
        assert!(add(&s, "a", None).unwrap() > a);
    }

    #[test]
    fn one_run_at_a_time_and_a_bounded_history() {
        let s = store();
        let a = add(&s, "a", None).unwrap();
        let first = s.start_run(a, RunTrigger::Manual, 5).unwrap().unwrap();
        assert_eq!(s.start_run(a, RunTrigger::Schedule, 6).unwrap(), None);
        let end = RunEnd {
            exit_code: Some(3),
            error: Some("exited with code 3"),
            output_json: Some("[]"),
        };
        assert!(s.finish_run(first, &end, 7).unwrap());
        assert!(!s.finish_run(first, &end, 8).unwrap());
        let (row, output) = s.run_output(first).unwrap().unwrap();
        assert_eq!((row.state.as_str(), row.exit_code), ("failed", Some(3)));
        assert_eq!(output.as_deref(), Some("[]"));

        for i in 0..40 {
            let id = s.start_run(a, RunTrigger::Schedule, i).unwrap().unwrap();
            s.finish_run(id, &RunEnd::default(), i).unwrap();
        }
        let runs = s.runs(a, 100).unwrap();
        assert_eq!(runs.len(), KEEP_RUNS as usize);
        assert_eq!(runs[0].started_at, 39);
        assert_eq!(runs[0].state, "succeeded");

        s.start_run(a, RunTrigger::Schedule, 50).unwrap().unwrap();
        assert_eq!(s.fail_interrupted_runs(60).unwrap(), 1);
        assert_eq!(s.runs(a, 1).unwrap()[0].state, "failed");
    }

    #[test]
    fn deleting_the_app_deletes_everything() {
        let s = store();
        let a = add(&s, "a", None).unwrap();
        let run = s.start_run(a, RunTrigger::Manual, 5).unwrap().unwrap();
        s.delete_app("blog").unwrap();
        assert!(s.schedule(a).unwrap().is_none());
        assert!(!s.finish_run(run, &RunEnd::default(), 7).unwrap());
    }
}
