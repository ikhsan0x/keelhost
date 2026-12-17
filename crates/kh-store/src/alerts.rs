//! Alerts opened and resolved by the monitor. Each change is also written
//! to the audit log with actor `system`.

use rusqlite::OptionalExtension;
use serde::Serialize;

use crate::{Result, Store};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AlertRow {
    pub id: i64,
    pub key: String,
    pub kind: String,
    pub subject: String,
    pub message: String,
    pub opened_at: i64,
    pub resolved_at: Option<i64>,
}

fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<AlertRow> {
    Ok(AlertRow {
        id: r.get(0)?,
        key: r.get(1)?,
        kind: r.get(2)?,
        subject: r.get(3)?,
        message: r.get(4)?,
        opened_at: r.get(5)?,
        resolved_at: r.get(6)?,
    })
}

const COLUMNS: &str = "id, key, kind, subject, message, opened_at, resolved_at";

impl Store {
    /// Opens an alert unless one with this key is already open. Returns the
    /// new row's id, or `None` if it was already open.
    pub fn open_alert(
        &self,
        key: &str,
        kind: &str,
        subject: &str,
        message: &str,
        now: i64,
    ) -> Result<Option<i64>> {
        let inserted = self.conn().execute(
            "INSERT INTO alerts (key, kind, subject, message, opened_at)
             VALUES (?1, ?2, ?3, ?4, ?5) ON CONFLICT DO NOTHING",
            (key, kind, subject, message, now),
        )?;
        if inserted == 0 {
            return Ok(None);
        }
        let id = self.conn().last_insert_rowid();
        self.audit("system", "alert.open", key, message)?;
        Ok(Some(id))
    }

    /// Resolves the open alert with this key, if any.
    pub fn resolve_alert(&self, key: &str, message: &str, now: i64) -> Result<Option<i64>> {
        let id: Option<i64> = self
            .conn()
            .query_row(
                "UPDATE alerts SET resolved_at = ?2 WHERE key = ?1 AND resolved_at IS NULL
                 RETURNING id",
                (key, now),
                |r| r.get(0),
            )
            .optional()?;
        if id.is_some() {
            self.audit("system", "alert.resolve", key, message)?;
        }
        Ok(id)
    }

    pub fn open_alert_keys(&self) -> Result<Vec<String>> {
        let conn = self.conn();
        let mut stmt = conn.prepare("SELECT key FROM alerts WHERE resolved_at IS NULL")?;
        let rows = stmt.query_map([], |r| r.get(0))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Open alerts first, then the most recently opened.
    pub fn alerts(&self, open_only: bool, limit: u32) -> Result<Vec<AlertRow>> {
        let conn = self.conn();
        let filter = if open_only {
            "WHERE resolved_at IS NULL"
        } else {
            ""
        };
        let mut stmt = conn.prepare(&format!(
            "SELECT {COLUMNS} FROM alerts {filter}
             ORDER BY resolved_at IS NOT NULL, opened_at DESC, id DESC LIMIT ?1"
        ))?;
        let rows = stmt.query_map([limit], row)?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_open_alert_per_key_and_audited() {
        let s = Store::open_in_memory().unwrap();
        assert!(
            s.open_alert("disk_full", "disk_full", "host", "Disk is 90% full", 10)
                .unwrap()
                .is_some()
        );
        assert!(
            s.open_alert("disk_full", "disk_full", "host", "again", 11)
                .unwrap()
                .is_none()
        );
        assert_eq!(s.open_alert_keys().unwrap(), ["disk_full"]);
        assert!(
            s.resolve_alert("disk_full", "Disk is 50% full", 20)
                .unwrap()
                .is_some()
        );
        assert!(s.resolve_alert("disk_full", "x", 21).unwrap().is_none());
        assert!(s.open_alert_keys().unwrap().is_empty());
        // A new incident with the same key opens a new row.
        s.open_alert("disk_full", "disk_full", "host", "Disk is 95% full", 30)
            .unwrap();
        let all = s.alerts(false, 10).unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].resolved_at, None);
        assert_eq!(all[1].resolved_at, Some(20));
        assert_eq!(s.alerts(true, 10).unwrap().len(), 1);

        let actions: Vec<_> = s
            .recent_audit(10)
            .unwrap()
            .into_iter()
            .map(|e| (e.actor, e.action))
            .collect();
        assert_eq!(
            actions,
            [
                ("system".to_owned(), "alert.open".to_owned()),
                ("system".to_owned(), "alert.resolve".to_owned()),
                ("system".to_owned(), "alert.open".to_owned()),
            ]
        );
        s.verify_audit_chain().unwrap();
    }
}
