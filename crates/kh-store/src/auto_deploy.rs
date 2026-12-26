//! Which apps deploy new commits by themselves (ADR-0018).

use rusqlite::OptionalExtension;

use crate::jobs::state;
use crate::{Result, Store};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AutoDeployRow {
    pub enabled: bool,
    /// The last commit that was dealt with, deployed or not.
    pub seen_commit: Option<String>,
    pub checked_at: Option<i64>,
    /// Why the last check could not read the branch.
    pub error: Option<String>,
}

impl Store {
    /// An app nobody turned it on for has it off.
    pub fn auto_deploy(&self, app: &str) -> Result<AutoDeployRow> {
        Ok(self
            .conn()
            .query_row(
                "SELECT enabled, seen_commit, checked_at, error FROM auto_deploys
                 WHERE app_slug = ?1",
                [app],
                |r| {
                    Ok(AutoDeployRow {
                        enabled: r.get(0)?,
                        seen_commit: r.get(1)?,
                        checked_at: r.get(2)?,
                        error: r.get(3)?,
                    })
                },
            )
            .optional()?
            .unwrap_or_default())
    }

    /// Turns it on or off. What was seen stays, so turning it off and on
    /// does not repeat a commit.
    pub fn set_auto_deploy(&self, app: &str, enabled: bool) -> Result<()> {
        self.conn().execute(
            "INSERT INTO auto_deploys (app_slug, enabled) VALUES (?1, ?2)
             ON CONFLICT (app_slug) DO UPDATE SET enabled = ?2, error = NULL",
            (app, enabled),
        )?;
        Ok(())
    }

    pub fn auto_deploy_apps(&self) -> Result<Vec<String>> {
        let conn = self.conn();
        let mut stmt =
            conn.prepare("SELECT app_slug FROM auto_deploys WHERE enabled = 1 ORDER BY app_slug")?;
        let rows = stmt.query_map([], |r| r.get(0))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Records a check: the commit that is dealt with now, or why the
    /// branch could not be read.
    pub fn record_auto_check(
        &self,
        app: &str,
        outcome: std::result::Result<&str, &str>,
        now: i64,
    ) -> Result<()> {
        let error = outcome
            .err()
            .map(|e| e.chars().take(1000).collect::<String>());
        self.conn().execute(
            "UPDATE auto_deploys SET seen_commit = coalesce(?2, seen_commit), error = ?3,
                 checked_at = ?4 WHERE app_slug = ?1",
            (app, outcome.ok(), error, now),
        )?;
        Ok(())
    }

    /// The commit of the app's newest deployment that was no rollback.
    pub fn last_deployed_commit(&self, app: &str) -> Result<Option<String>> {
        Ok(self
            .conn()
            .query_row(
                "SELECT source_commit FROM deployments
                 WHERE app_slug = ?1 AND rollback_of IS NULL ORDER BY id DESC LIMIT 1",
                [app],
                |r| r.get(0),
            )
            .optional()?
            .flatten())
    }

    /// Whether a job for the app waits or runs.
    pub fn has_open_job(&self, app: &str) -> Result<bool> {
        Ok(self.conn().query_row(
            "SELECT EXISTS (SELECT 1 FROM jobs WHERE app_slug = ?1 AND state IN (?2, ?3))",
            (app, state::QUEUED, state::RUNNING),
            |r| r.get(0),
        )?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apps::{AppLimits, NewApp};

    #[test]
    fn remembers_what_it_saw() {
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
        assert_eq!(s.auto_deploy("blog").unwrap(), AutoDeployRow::default());
        s.set_auto_deploy("blog", true).unwrap();
        assert_eq!(s.auto_deploy_apps().unwrap(), ["blog"]);
        s.record_auto_check("blog", Ok("abc"), 5).unwrap();
        s.record_auto_check("blog", Err("no such branch"), 6)
            .unwrap();
        let row = s.auto_deploy("blog").unwrap();
        assert_eq!(row.seen_commit.as_deref(), Some("abc"));
        assert_eq!(row.error.as_deref(), Some("no such branch"));
        assert_eq!(row.checked_at, Some(6));
        s.set_auto_deploy("blog", false).unwrap();
        assert!(s.auto_deploy_apps().unwrap().is_empty());
        assert_eq!(
            s.auto_deploy("blog").unwrap().seen_commit.as_deref(),
            Some("abc")
        );
    }

    #[test]
    fn rollbacks_do_not_count_as_the_deployed_commit() {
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
        assert_eq!(s.last_deployed_commit("blog").unwrap(), None);
        let old = s.create_deployment("blog", 1).unwrap();
        s.start_build(old, Some("aaa")).unwrap();
        let new = s.create_deployment("blog", 2).unwrap();
        s.start_build(new, Some("bbb")).unwrap();
        s.create_rollback("blog", old, 3).unwrap();
        assert_eq!(
            s.last_deployed_commit("blog").unwrap().as_deref(),
            Some("bbb")
        );
        assert!(!s.has_open_job("blog").unwrap());
        s.enqueue_job("{}", Some("blog"), 1).unwrap();
        assert!(s.has_open_job("blog").unwrap());
    }
}
