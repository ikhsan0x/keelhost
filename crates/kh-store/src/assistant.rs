//! The assistant's runs, plans and token count (ADR-0025).

use rusqlite::{Connection, OptionalExtension, Row};

use crate::{Result, Store};

/// Runs that are kept, with their plans.
const KEEP_RUNS: i64 = 50;
const SECS_PER_DAY: i64 = 24 * 60 * 60;
/// Present and `off` when the owner turned every AI feature off.
const SWITCH: &str = "ai.enabled";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunRow {
    pub id: i64,
    pub question: Option<String>,
    pub app_slug: Option<String>,
    /// `running`, `done` or `failed`.
    pub state: String,
    pub report_json: Option<String>,
    pub answer: Option<String>,
    pub error: Option<String>,
    pub model: Option<String>,
    pub created_at: i64,
    pub finished_at: Option<i64>,
    /// The API token that proposed a plan over MCP (ADR-0036), as its public
    /// id and name.
    pub token: Option<(String, String)>,
}

/// What a run came to. `error` marks it as failed; the report stays, since
/// the checks do not depend on the AI.
#[derive(Debug, Clone, Copy, Default)]
pub struct RunResult<'a> {
    pub report_json: Option<&'a str>,
    pub answer: Option<&'a str>,
    pub error: Option<&'a str>,
    pub model: Option<&'a str>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    Runbook,
    Ai,
}

impl Origin {
    pub fn as_str(self) -> &'static str {
        match self {
            Origin::Runbook => "runbook",
            Origin::Ai => "ai",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct NewPlan<'a> {
    pub run_id: i64,
    pub origin: Origin,
    pub finding: Option<u32>,
    pub plan_json: &'a str,
    pub plan_hash: &'a str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanRow {
    pub id: i64,
    pub run_id: i64,
    /// `runbook` or `ai`.
    pub origin: String,
    pub finding: Option<u32>,
    pub plan_json: String,
    pub plan_hash: String,
    /// `proposed`, `running`, `succeeded`, `failed` or `dismissed`.
    pub state: String,
    pub approval_json: Option<String>,
    pub approved_by: Option<String>,
    pub started_at: Option<i64>,
    pub step: u32,
    pub job_id: Option<i64>,
    pub error: Option<String>,
    pub created_at: i64,
}

fn run(r: &Row<'_>) -> rusqlite::Result<RunRow> {
    Ok(RunRow {
        id: r.get(0)?,
        question: r.get(1)?,
        app_slug: r.get(2)?,
        state: r.get(3)?,
        report_json: r.get(4)?,
        answer: r.get(5)?,
        error: r.get(6)?,
        model: r.get(7)?,
        created_at: r.get(8)?,
        finished_at: r.get(9)?,
        token: r
            .get::<_, Option<String>>(10)?
            .zip(r.get::<_, Option<String>>(11)?),
    })
}

const RUN: &str = "SELECT id, question, app_slug, state, report_json, answer, error, model, \
     created_at, finished_at, token_id, token_name FROM assistant_runs";

fn plan(r: &Row<'_>) -> rusqlite::Result<PlanRow> {
    Ok(PlanRow {
        id: r.get(0)?,
        run_id: r.get(1)?,
        origin: r.get(2)?,
        finding: r.get(3)?,
        plan_json: r.get(4)?,
        plan_hash: r.get(5)?,
        state: r.get(6)?,
        approval_json: r.get(7)?,
        approved_by: r.get(8)?,
        started_at: r.get(9)?,
        step: r.get(10)?,
        job_id: r.get(11)?,
        error: r.get(12)?,
        created_at: r.get(13)?,
    })
}

const PLAN: &str = "SELECT id, run_id, origin, finding, plan_json, plan_hash, state, \
     approval_json, approved_by, started_at, step, job_id, error, created_at FROM assistant_plans";

/// Keeps the last [`KEEP_RUNS`] and those with a plan under way.
fn drop_old_runs(conn: &Connection, newest: i64) -> Result<()> {
    conn.execute(
        "DELETE FROM assistant_runs WHERE id <= ?1 AND NOT EXISTS (
             SELECT 1 FROM assistant_plans p
             WHERE p.run_id = assistant_runs.id AND p.state = 'running')",
        [newest - KEEP_RUNS],
    )?;
    Ok(())
}

fn short(error: &str) -> String {
    error.chars().take(1000).collect()
}

impl Store {
    /// False after `keel ai off` or the switch in the panel.
    pub fn ai_enabled(&self) -> Result<bool> {
        Ok(self.setting(SWITCH)?.as_deref() != Some("off"))
    }

    pub fn set_ai_enabled(&self, on: bool) -> Result<()> {
        self.set_setting(SWITCH, if on { "on" } else { "off" })
    }

    /// Records a new run, or returns `None` while another one goes. Old
    /// runs are deleted, except those with a plan under way.
    pub fn start_assistant_run(
        &self,
        question: Option<&str>,
        app: Option<&str>,
        now: i64,
    ) -> Result<Option<i64>> {
        let conn = self.conn();
        let id = conn
            .query_row(
                "INSERT INTO assistant_runs (question, app_slug, state, created_at)
                 VALUES (?1, ?2, 'running', ?3) ON CONFLICT DO NOTHING RETURNING id",
                (question, app, now),
                |r| r.get(0),
            )
            .optional()?;
        if let Some(id) = id {
            drop_old_runs(&conn, id)?;
        }
        Ok(id)
    }

    /// Records that a token proposed something over MCP, as a run that is
    /// already over. Returns `None` while `most` plans of tokens wait for
    /// the owner since `since`.
    pub fn add_mcp_run(
        &self,
        (token_id, token_name): (&str, &str),
        app: Option<&str>,
        (most, since): (u32, i64),
        now: i64,
    ) -> Result<Option<i64>> {
        let conn = self.conn();
        let id = conn
            .query_row(
                "INSERT INTO assistant_runs
                     (app_slug, state, created_at, finished_at, token_id, token_name)
                 SELECT ?1, 'done', ?2, ?2, ?3, ?4 WHERE (
                     SELECT count(*) FROM assistant_plans p JOIN assistant_runs r ON r.id = p.run_id
                     WHERE r.token_id IS NOT NULL AND p.state = 'proposed' AND p.created_at > ?5
                 ) < ?6 RETURNING id",
                (app, now, token_id, token_name, since, most),
                |r| r.get(0),
            )
            .optional()?;
        if let Some(id) = id {
            drop_old_runs(&conn, id)?;
        }
        Ok(id)
    }

    pub fn finish_assistant_run(&self, id: i64, result: &RunResult<'_>, now: i64) -> Result<()> {
        let state = if result.error.is_some() {
            "failed"
        } else {
            "done"
        };
        self.conn().execute(
            "UPDATE assistant_runs SET state = ?2, report_json = ?3, answer = ?4, error = ?5,
                 model = ?6, finished_at = ?7 WHERE id = ?1",
            (
                id,
                state,
                result.report_json,
                result.answer,
                result.error.map(short),
                result.model,
                now,
            ),
        )?;
        Ok(())
    }

    /// Call once at startup: runs do not survive a restart.
    pub fn fail_interrupted_assistant_runs(&self, now: i64) -> Result<usize> {
        Ok(self.conn().execute(
            "UPDATE assistant_runs SET state = 'failed', finished_at = ?1,
                 error = 'the panel was restarted' WHERE state = 'running'",
            [now],
        )?)
    }

    pub fn assistant_run(&self, id: i64) -> Result<Option<RunRow>> {
        let sql = format!("{RUN} WHERE id = ?1");
        Ok(self.conn().query_row(&sql, [id], run).optional()?)
    }

    /// Newest first.
    pub fn assistant_runs(&self, limit: u32) -> Result<Vec<RunRow>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(&format!("{RUN} ORDER BY id DESC LIMIT ?1"))?;
        let rows = stmt.query_map([limit], run)?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn add_plan(&self, new: &NewPlan<'_>, now: i64) -> Result<i64> {
        Ok(self.conn().query_row(
            "INSERT INTO assistant_plans
                 (run_id, origin, finding, plan_json, plan_hash, state, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, 'proposed', ?6, ?6) RETURNING id",
            (
                new.run_id,
                new.origin.as_str(),
                new.finding,
                new.plan_json,
                new.plan_hash,
                now,
            ),
            |r| r.get(0),
        )?)
    }

    pub fn plan(&self, id: i64) -> Result<Option<PlanRow>> {
        let sql = format!("{PLAN} WHERE id = ?1");
        Ok(self.conn().query_row(&sql, [id], plan).optional()?)
    }

    pub fn plans_of_run(&self, run: i64) -> Result<Vec<PlanRow>> {
        self.plans("WHERE run_id = ?1 ORDER BY id", run)
    }

    pub fn running_plans(&self) -> Result<Vec<PlanRow>> {
        self.plans("WHERE state = 'running' AND id > ?1 ORDER BY id", 0)
    }

    fn plans(&self, filter: &str, arg: i64) -> Result<Vec<PlanRow>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(&format!("{PLAN} {filter}"))?;
        let rows = stmt.query_map([arg], plan)?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Lets a proposed plan run. False if it is no longer waiting.
    pub fn approve_plan(&self, id: i64, approval_json: &str, by: &str, now: i64) -> Result<bool> {
        Ok(self.conn().execute(
            "UPDATE assistant_plans SET state = 'running', approval_json = ?2, approved_by = ?3,
                 updated_at = ?4 WHERE id = ?1 AND state = 'proposed'",
            (id, approval_json, by, now),
        )? == 1)
    }

    pub fn dismiss_plan(&self, id: i64, now: i64) -> Result<bool> {
        Ok(self.conn().execute(
            "UPDATE assistant_plans SET state = 'dismissed', updated_at = ?2
             WHERE id = ?1 AND state = 'proposed'",
            (id, now),
        )? == 1)
    }

    /// Queues the job of a plan's current step and notes it in one
    /// transaction, so a crash can neither lose the job nor queue it twice.
    pub fn queue_plan_step(&self, id: i64, kind_json: &str, app: &str, now: i64) -> Result<i64> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let job: i64 = tx.query_row(
            "INSERT INTO jobs (kind_json, app_slug, state, plan_hash, created_at, updated_at)
             SELECT ?2, ?3, ?4, plan_hash, ?5, ?5 FROM assistant_plans WHERE id = ?1
             RETURNING id",
            (id, kind_json, app, crate::jobs::state::QUEUED, now),
            |r| r.get(0),
        )?;
        tx.execute(
            "UPDATE assistant_plans SET job_id = ?2, started_at = coalesce(started_at, ?3),
                 updated_at = ?3 WHERE id = ?1 AND state = 'running'",
            (id, job, now),
        )?;
        tx.commit()?;
        Ok(job)
    }

    /// Moves a running plan on to its next step.
    pub fn next_plan_step(&self, id: i64, now: i64) -> Result<()> {
        self.conn().execute(
            "UPDATE assistant_plans SET step = step + 1, job_id = NULL,
                 started_at = coalesce(started_at, ?2), updated_at = ?2
             WHERE id = ?1 AND state = 'running'",
            (id, now),
        )?;
        Ok(())
    }

    pub fn finish_plan(&self, id: i64, error: Option<&str>, now: i64) -> Result<()> {
        let state = if error.is_some() {
            "failed"
        } else {
            "succeeded"
        };
        self.conn().execute(
            "UPDATE assistant_plans SET state = ?2, error = ?3, updated_at = ?4
             WHERE id = ?1 AND state = 'running'",
            (id, state, error.map(short), now),
        )?;
        Ok(())
    }

    /// Tokens used on the day (UTC) of `now`.
    pub fn ai_tokens_used(&self, now: i64) -> Result<u64> {
        let used: Option<i64> = self
            .conn()
            .query_row(
                "SELECT tokens FROM assistant_usage WHERE day = ?1",
                [now.div_euclid(SECS_PER_DAY)],
                |r| r.get(0),
            )
            .optional()?;
        Ok(used.and_then(|t| u64::try_from(t).ok()).unwrap_or(0))
    }

    pub fn use_ai_tokens(&self, tokens: u64, now: i64) -> Result<()> {
        let tokens = i64::try_from(tokens).unwrap_or(i64::MAX >> 8);
        self.conn().execute(
            "INSERT INTO assistant_usage (day, tokens) VALUES (?1, ?2)
             ON CONFLICT (day) DO UPDATE SET tokens = tokens + ?2",
            (now.div_euclid(SECS_PER_DAY), tokens),
        )?;
        Ok(())
    }

    /// Every sealed secret with its scope and name. The assistant opens
    /// them to remove their values from what it sends.
    pub fn all_secrets(&self) -> Result<Vec<(String, String, Vec<u8>)>> {
        let conn = self.conn();
        let mut stmt = conn.prepare("SELECT scope, name, sealed FROM secrets")?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn proposed(s: &Store, run_id: i64) -> i64 {
        let new = NewPlan {
            run_id,
            origin: Origin::Ai,
            finding: None,
            plan_json: "{}",
            plan_hash: "abc",
        };
        s.add_plan(&new, 5).unwrap()
    }

    #[test]
    fn one_run_at_a_time_and_old_ones_go() {
        let s = Store::open_in_memory().unwrap();
        let first = s
            .start_assistant_run(Some("why?"), None, 1)
            .unwrap()
            .unwrap();
        assert_eq!(s.start_assistant_run(None, None, 1).unwrap(), None);
        let result = RunResult {
            report_json: Some("{}"),
            error: Some("no answer"),
            ..RunResult::default()
        };
        s.finish_assistant_run(first, &result, 2).unwrap();
        let row = s.assistant_run(first).unwrap().unwrap();
        assert_eq!((row.state.as_str(), row.finished_at), ("failed", Some(2)));
        let plan = proposed(&s, first);
        assert!(s.approve_plan(plan, "{}", "kevin", 3).unwrap());
        for i in 0..KEEP_RUNS + 5 {
            let id = s
                .start_assistant_run(None, Some("blog"), i)
                .unwrap()
                .unwrap();
            s.finish_assistant_run(id, &RunResult::default(), i)
                .unwrap();
        }
        let left = s.assistant_runs(500).unwrap();
        assert_eq!(left.len() as i64, KEEP_RUNS + 1);
        // The first one still has a plan under way.
        assert_eq!(left.last().unwrap().id, first);
        s.start_assistant_run(None, None, 9).unwrap().unwrap();
        assert_eq!(s.fail_interrupted_assistant_runs(10).unwrap(), 1);
    }

    #[test]
    fn only_so_many_plans_of_tokens_wait_at_once() {
        let s = Store::open_in_memory().unwrap();
        let add = |now| s.add_mcp_run(("t1", "claude"), Some("blog"), (2, now - 60), now);
        let first = add(5).unwrap().unwrap();
        let row = s.assistant_run(first).unwrap().unwrap();
        assert_eq!(row.token, Some(("t1".into(), "claude".into())));
        assert_eq!((row.state.as_str(), row.finished_at), ("done", Some(5)));
        let plan = proposed(&s, first);
        let second = add(5).unwrap().unwrap();
        proposed(&s, second);
        assert_eq!(add(6).unwrap(), None);
        // The owner answered one, or it is too old to be approved.
        assert!(s.dismiss_plan(plan, 7).unwrap());
        assert!(add(8).unwrap().is_some());
        proposed(&s, second);
        assert_eq!(add(9).unwrap(), None);
        assert!(add(70).unwrap().is_some());
        // The owner's own runs are neither counted nor held up.
        let own = s.start_assistant_run(None, None, 9).unwrap().unwrap();
        assert_eq!(s.assistant_run(own).unwrap().unwrap().token, None);
    }

    #[test]
    fn a_plan_moves_only_forward() {
        let s = Store::open_in_memory().unwrap();
        let run = s.start_assistant_run(None, None, 1).unwrap().unwrap();
        let id = proposed(&s, run);
        assert!(s.running_plans().unwrap().is_empty());
        assert!(s.approve_plan(id, "{\"a\":1}", "kevin", 6).unwrap());
        assert!(!s.approve_plan(id, "{}", "mallory", 7).unwrap());
        assert!(!s.dismiss_plan(id, 7).unwrap());
        let job = s.queue_plan_step(id, "{}", "blog", 8).unwrap();
        let row = &s.running_plans().unwrap()[0];
        assert_eq!(
            (row.job_id, row.started_at, row.step),
            (Some(job), Some(8), 0)
        );
        assert_eq!(row.approved_by.as_deref(), Some("kevin"));
        assert_eq!(s.job(job).unwrap().unwrap().state, "queued");
        s.next_plan_step(id, 9).unwrap();
        s.finish_plan(id, None, 10).unwrap();
        s.finish_plan(id, Some("late"), 11).unwrap();
        let row = s.plan(id).unwrap().unwrap();
        assert_eq!(
            (row.state.as_str(), row.step, row.job_id),
            ("succeeded", 1, None)
        );
        let other = proposed(&s, run);
        assert!(s.dismiss_plan(other, 12).unwrap());
        assert_eq!(s.plans_of_run(run).unwrap().len(), 2);
    }

    #[test]
    fn tokens_count_per_day_and_the_switch_holds() {
        let s = Store::open_in_memory().unwrap();
        s.use_ai_tokens(10, SECS_PER_DAY * 3).unwrap();
        s.use_ai_tokens(5, SECS_PER_DAY * 4 - 1).unwrap();
        s.use_ai_tokens(1, SECS_PER_DAY * 4).unwrap();
        assert_eq!(s.ai_tokens_used(SECS_PER_DAY * 3 + 9).unwrap(), 15);
        assert_eq!(s.ai_tokens_used(SECS_PER_DAY * 4).unwrap(), 1);
        assert!(s.ai_enabled().unwrap());
        s.set_ai_enabled(false).unwrap();
        assert!(!s.ai_enabled().unwrap());
        s.set_ai_enabled(true).unwrap();
        assert!(s.ai_enabled().unwrap());
    }
}
