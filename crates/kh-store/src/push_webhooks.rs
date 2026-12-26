//! The webhook of each app that its Git host calls after a push (ADR-0035).

use rusqlite::{OptionalExtension, Row};

use crate::{Result, Store};

/// Name of the sealed secret within [`scope`].
pub const SECRET: &str = "secret";

/// Scope under which an app's webhook secret is sealed.
pub fn scope(app: &str) -> String {
    format!("hook:{app}")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushWebhookRow {
    pub app: String,
    /// The end of its address. Knowing it is no proof of anything.
    pub public_id: String,
    pub created_at: i64,
    pub last_ok_at: Option<i64>,
    /// The last request without a valid signature or token.
    pub last_refused_at: Option<i64>,
}

const SELECT: &str =
    "SELECT app_slug, public_id, created_at, last_ok_at, last_refused_at FROM push_webhooks";

fn row(r: &Row<'_>) -> rusqlite::Result<PushWebhookRow> {
    Ok(PushWebhookRow {
        app: r.get(0)?,
        public_id: r.get(1)?,
        created_at: r.get(2)?,
        last_ok_at: r.get(3)?,
        last_refused_at: r.get(4)?,
    })
}

impl Store {
    /// Gives the app a webhook. An earlier one stops working.
    pub fn put_push_webhook(
        &self,
        app: &str,
        public_id: &str,
        sealed: &[u8],
        now: i64,
    ) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        tx.execute(
            "INSERT OR REPLACE INTO push_webhooks (app_slug, public_id, created_at)
             VALUES (?1, ?2, ?3)",
            (app, public_id, now),
        )?;
        tx.execute(
            "INSERT OR REPLACE INTO secrets (scope, name, sealed, updated_at)
             VALUES (?1, ?2, ?3, ?4)",
            (scope(app), SECRET, sealed, now),
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn push_webhook(&self, app: &str) -> Result<Option<PushWebhookRow>> {
        let sql = format!("{SELECT} WHERE app_slug = ?1");
        Ok(self.conn().query_row(&sql, [app], row).optional()?)
    }

    pub fn push_webhook_by_id(&self, public_id: &str) -> Result<Option<PushWebhookRow>> {
        let sql = format!("{SELECT} WHERE public_id = ?1");
        Ok(self.conn().query_row(&sql, [public_id], row).optional()?)
    }

    /// Returns false if the app had none.
    pub fn delete_push_webhook(&self, app: &str) -> Result<bool> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        tx.execute("DELETE FROM secrets WHERE scope = ?1", [scope(app)])?;
        let found = tx.execute("DELETE FROM push_webhooks WHERE app_slug = ?1", [app])?;
        tx.commit()?;
        Ok(found == 1)
    }

    /// Notes that a request came, and whether its sender proved itself.
    pub fn touch_push_webhook(&self, public_id: &str, ok: bool, now: i64) -> Result<()> {
        let column = if ok { "last_ok_at" } else { "last_refused_at" };
        self.conn().execute(
            &format!("UPDATE push_webhooks SET {column} = ?2 WHERE public_id = ?1"),
            (public_id, now),
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apps::{AppLimits, NewApp};

    fn store() -> Store {
        let s = Store::open_in_memory().unwrap();
        create(&s);
        s
    }

    fn create(s: &Store) {
        let app = NewApp {
            slug: "blog",
            source_json: "{}",
            internal_port: 80,
            limits: AppLimits::default(),
            domains: &[],
            volume: None,
        };
        s.create_app(&app, 1).unwrap();
    }

    #[test]
    fn a_new_webhook_replaces_the_old_one() {
        let s = store();
        assert_eq!(s.push_webhook("blog").unwrap(), None);
        s.put_push_webhook("blog", "one", b"sealed-1", 5).unwrap();
        s.touch_push_webhook("one", true, 6).unwrap();
        s.touch_push_webhook("one", false, 7).unwrap();
        let hook = s.push_webhook_by_id("one").unwrap().unwrap();
        assert_eq!((hook.last_ok_at, hook.last_refused_at), (Some(6), Some(7)));

        s.put_push_webhook("blog", "two", b"sealed-2", 8).unwrap();
        assert_eq!(s.push_webhook_by_id("one").unwrap(), None);
        let hook = s.push_webhook("blog").unwrap().unwrap();
        assert_eq!((hook.public_id.as_str(), hook.last_ok_at), ("two", None));
        assert_eq!(
            s.secret(&scope("blog"), SECRET).unwrap().unwrap(),
            b"sealed-2"
        );
        assert!(s.delete_push_webhook("blog").unwrap());
        assert!(!s.delete_push_webhook("blog").unwrap());
        assert_eq!(s.secret(&scope("blog"), SECRET).unwrap(), None);
    }

    #[test]
    fn a_later_app_of_the_same_name_does_not_inherit_it() {
        let s = store();
        s.put_push_webhook("blog", "one", b"sealed", 5).unwrap();
        s.delete_app("blog").unwrap();
        create(&s);
        assert_eq!(s.push_webhook("blog").unwrap(), None);
        assert_eq!(s.push_webhook_by_id("one").unwrap(), None);
        assert_eq!(s.secret(&scope("blog"), SECRET).unwrap(), None);
    }
}
