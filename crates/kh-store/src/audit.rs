//! Tamper-evident audit log. Each event's hash covers the previous event's
//! hash and the event's own fields, so editing or deleting a row breaks the
//! chain from that point on, which [`Store::verify_audit_chain`] detects.
//! Callers must never put secret values in `detail`.

use rusqlite::OptionalExtension;
use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::{Result, Store, StoreError, now};

const GENESIS: &str = "0000000000000000000000000000000000000000000000000000000000000000";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AuditEvent {
    pub seq: i64,
    pub at: i64,
    pub actor: String,
    pub action: String,
    pub target: String,
    pub detail: String,
}

fn event_hash(
    prev: &str,
    at: i64,
    actor: &str,
    action: &str,
    target: &str,
    detail: &str,
) -> String {
    let mut h = Sha256::new();
    h.update(prev.as_bytes());
    for field in [at.to_string().as_str(), actor, action, target, detail] {
        // Length-prefix each field so boundaries cannot be shifted.
        h.update((field.len() as u64).to_be_bytes());
        h.update(field.as_bytes());
    }
    hex::encode(h.finalize())
}

impl Store {
    /// Appends an event to the chain.
    pub fn audit(&self, actor: &str, action: &str, target: &str, detail: &str) -> Result<()> {
        let conn = self.conn();
        let prev: String = conn
            .query_row(
                "SELECT hash FROM audit_events ORDER BY seq DESC LIMIT 1",
                [],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or_else(|| GENESIS.to_owned());
        let at = now();
        let hash = event_hash(&prev, at, actor, action, target, detail);
        conn.execute(
            "INSERT INTO audit_events (at, actor, action, target, detail, prev_hash, hash)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            (at, actor, action, target, detail, &prev, &hash),
        )?;
        Ok(())
    }

    /// Most recent events first.
    pub fn recent_audit(&self, limit: u32) -> Result<Vec<AuditEvent>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT seq, at, actor, action, target, detail FROM audit_events
             ORDER BY seq DESC LIMIT ?1",
        )?;
        let rows = stmt.query_map([limit], |r| {
            Ok(AuditEvent {
                seq: r.get(0)?,
                at: r.get(1)?,
                actor: r.get(2)?,
                action: r.get(3)?,
                target: r.get(4)?,
                detail: r.get(5)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// One page of events, newest first, strictly older than `before` (a
    /// `seq`) when given. Optionally only events whose action starts with
    /// `action_prefix` (for example `app.` or `auth.`).
    pub fn audit_page(
        &self,
        before: Option<i64>,
        action_prefix: Option<&str>,
        limit: u32,
    ) -> Result<Vec<AuditEvent>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT seq, at, actor, action, target, detail FROM audit_events
             WHERE seq < ?1 AND substr(action, 1, length(?2)) = ?2
             ORDER BY seq DESC LIMIT ?3",
        )?;
        let rows = stmt.query_map(
            (
                before.unwrap_or(i64::MAX),
                action_prefix.unwrap_or(""),
                limit,
            ),
            |r| {
                Ok(AuditEvent {
                    seq: r.get(0)?,
                    at: r.get(1)?,
                    actor: r.get(2)?,
                    action: r.get(3)?,
                    target: r.get(4)?,
                    detail: r.get(5)?,
                })
            },
        )?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Recomputes every hash from the start of the log.
    pub fn verify_audit_chain(&self) -> Result<()> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT seq, at, actor, action, target, detail, prev_hash, hash
             FROM audit_events ORDER BY seq",
        )?;
        let mut rows = stmt.query([])?;
        let mut prev = GENESIS.to_owned();
        while let Some(r) = rows.next()? {
            let seq: i64 = r.get(0)?;
            let stored_prev: String = r.get(6)?;
            let stored: String = r.get(7)?;
            let expected = event_hash(
                &prev,
                r.get(1)?,
                &r.get::<_, String>(2)?,
                &r.get::<_, String>(3)?,
                &r.get::<_, String>(4)?,
                &r.get::<_, String>(5)?,
            );
            if stored_prev != prev || stored != expected {
                return Err(StoreError::AuditChainBroken(seq));
            }
            prev = stored;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chain_detects_edits_and_deletions() {
        let s = Store::open_in_memory().unwrap();
        for i in 0..4 {
            s.audit("owner", "app.deploy", &format!("app:a{i}"), "{}")
                .unwrap();
        }
        s.verify_audit_chain().unwrap();
        assert_eq!(s.recent_audit(2).unwrap()[0].target, "app:a3");
        let page = s.audit_page(Some(3), Some("app."), 10).unwrap();
        assert_eq!(page.iter().map(|e| e.seq).collect::<Vec<_>>(), [2, 1]);
        assert!(s.audit_page(None, Some("auth."), 10).unwrap().is_empty());

        s.conn()
            .execute(
                "UPDATE audit_events SET actor = 'mallory' WHERE seq = 2",
                [],
            )
            .unwrap();
        assert!(matches!(
            s.verify_audit_chain(),
            Err(StoreError::AuditChainBroken(2))
        ));

        let s = Store::open_in_memory().unwrap();
        for _ in 0..3 {
            s.audit("owner", "x", "y", "z").unwrap();
        }
        s.conn()
            .execute("DELETE FROM audit_events WHERE seq = 2", [])
            .unwrap();
        assert!(matches!(
            s.verify_audit_chain(),
            Err(StoreError::AuditChainBroken(3))
        ));
    }
}
