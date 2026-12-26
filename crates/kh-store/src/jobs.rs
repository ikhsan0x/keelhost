//! Durable job queue. A job is claimed by flipping it to `running` in the
//! same statement that selects it, so two workers can never run the same
//! job. Jobs left `running` by a crash are re-queued on startup.

use rusqlite::{OptionalExtension, Row};

use crate::{Result, Store};

pub mod state {
    pub const QUEUED: &str = "queued";
    pub const RUNNING: &str = "running";
    pub const SUCCEEDED: &str = "succeeded";
    pub const FAILED: &str = "failed";
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobRow {
    pub id: i64,
    /// `kh_core::JobKind` as JSON.
    pub kind_json: String,
    pub app_slug: Option<String>,
    pub state: String,
    pub attempts: i64,
    pub last_error: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

const COLS: &str = "id, kind_json, app_slug, state, attempts, last_error, created_at, updated_at";

fn job(r: &Row<'_>) -> rusqlite::Result<JobRow> {
    Ok(JobRow {
        id: r.get(0)?,
        kind_json: r.get(1)?,
        app_slug: r.get(2)?,
        state: r.get(3)?,
        attempts: r.get(4)?,
        last_error: r.get(5)?,
        created_at: r.get(6)?,
        updated_at: r.get(7)?,
    })
}

impl Store {
    pub fn enqueue_job(&self, kind_json: &str, app: Option<&str>, now: i64) -> Result<i64> {
        let conn = self.conn();
        conn.execute(
            "INSERT INTO jobs (kind_json, app_slug, state, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?4)",
            (kind_json, app, state::QUEUED, now),
        )?;
        Ok(conn.last_insert_rowid())
    }

    /// Claims the oldest runnable job. Jobs for an app that already has a
    /// running job wait, so one app never has two workflows at once.
    pub fn claim_job(&self, now: i64) -> Result<Option<JobRow>> {
        let sql = format!(
            "UPDATE jobs SET state = ?1, attempts = attempts + 1, updated_at = ?3
             WHERE id = (
                SELECT j.id FROM jobs j
                WHERE j.state = ?2 AND j.run_after <= ?3
                  AND (j.app_slug IS NULL OR NOT EXISTS (
                      SELECT 1 FROM jobs r WHERE r.state = ?1 AND r.app_slug = j.app_slug))
                ORDER BY j.id LIMIT 1)
             RETURNING {COLS}"
        );
        Ok(self
            .conn()
            .query_row(&sql, (state::RUNNING, state::QUEUED, now), job)
            .optional()?)
    }

    pub fn finish_job(
        &self,
        id: i64,
        final_state: &str,
        error: Option<&str>,
        now: i64,
    ) -> Result<()> {
        self.conn().execute(
            "UPDATE jobs SET state = ?2, last_error = ?3, updated_at = ?4 WHERE id = ?1",
            (id, final_state, error, now),
        )?;
        Ok(())
    }

    pub fn retry_job(&self, id: i64, run_after: i64, error: &str, now: i64) -> Result<()> {
        self.conn().execute(
            "UPDATE jobs SET state = ?2, run_after = ?3, last_error = ?4, updated_at = ?5 WHERE id = ?1",
            (id, state::QUEUED, run_after, error, now),
        )?;
        Ok(())
    }

    /// Crash recovery: jobs that were running when the panel stopped.
    pub fn requeue_running_jobs(&self, now: i64) -> Result<usize> {
        Ok(self.conn().execute(
            "UPDATE jobs SET state = ?2, updated_at = ?3 WHERE state = ?1",
            (state::RUNNING, state::QUEUED, now),
        )?)
    }

    pub fn job(&self, id: i64) -> Result<Option<JobRow>> {
        let sql = format!("SELECT {COLS} FROM jobs WHERE id = ?1");
        Ok(self.conn().query_row(&sql, [id], job).optional()?)
    }

    /// The oldest job of exactly this kind that has not been tried yet.
    pub fn waiting_job(&self, kind_json: &str) -> Result<Option<JobRow>> {
        let sql = format!(
            "SELECT {COLS} FROM jobs WHERE state = ?1 AND attempts = 0 AND kind_json = ?2
             ORDER BY id LIMIT 1"
        );
        Ok(self
            .conn()
            .query_row(&sql, (state::QUEUED, kind_json), job)
            .optional()?)
    }

    /// Newest first, optionally for one app.
    pub fn recent_jobs(&self, app: Option<&str>, limit: u32) -> Result<Vec<JobRow>> {
        let conn = self.conn();
        let sql = format!(
            "SELECT {COLS} FROM jobs WHERE (?1 IS NULL OR app_slug = ?1) ORDER BY id DESC LIMIT ?2"
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map((app, limit), job)?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_job_that_never_ran_is_waiting() {
        let s = Store::open_in_memory().unwrap();
        assert!(s.waiting_job("a").unwrap().is_none());
        s.enqueue_job("b", Some("blog"), 1).unwrap();
        let id = s.enqueue_job("a", Some("blog"), 1).unwrap();
        s.enqueue_job("a", Some("blog"), 1).unwrap();
        assert_eq!(s.waiting_job("a").unwrap().unwrap().id, id);
        let ran = s.claim_job(1).unwrap().unwrap();
        s.retry_job(ran.id, 60, "later", 1).unwrap();
        assert!(s.waiting_job("b").unwrap().is_none(), "it waits to retry");
    }

    #[test]
    fn claim_is_exclusive_per_app_and_survives_restart() {
        let s = Store::open_in_memory().unwrap();
        let a1 = s.enqueue_job("{}", Some("blog"), 1).unwrap();
        let a2 = s.enqueue_job("{}", Some("blog"), 1).unwrap();
        let b1 = s.enqueue_job("{}", Some("shop"), 1).unwrap();

        assert_eq!(s.claim_job(2).unwrap().unwrap().id, a1);
        // blog is busy, so shop's job is next.
        assert_eq!(s.claim_job(2).unwrap().unwrap().id, b1);
        assert!(s.claim_job(2).unwrap().is_none());

        // Crash: a1 and b1 were running.
        assert_eq!(s.requeue_running_jobs(3).unwrap(), 2);
        let again = s.claim_job(4).unwrap().unwrap();
        assert_eq!((again.id, again.attempts), (a1, 2));
        s.finish_job(a1, state::SUCCEEDED, None, 5).unwrap();
        assert_eq!(s.claim_job(6).unwrap().unwrap().id, a2);
    }

    #[test]
    fn retry_waits_until_run_after() {
        let s = Store::open_in_memory().unwrap();
        let id = s.enqueue_job("{}", None, 1).unwrap();
        s.claim_job(1).unwrap().unwrap();
        s.retry_job(id, 100, "helper unavailable", 2).unwrap();
        assert!(s.claim_job(99).unwrap().is_none());
        let j = s.claim_job(100).unwrap().unwrap();
        assert_eq!(j.last_error.as_deref(), Some("helper unavailable"));
        assert_eq!(s.recent_jobs(None, 10).unwrap().len(), 1);
    }
}
