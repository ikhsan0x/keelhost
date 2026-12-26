//! The Redis of an app (ADR-0027).

use rusqlite::OptionalExtension;

use crate::{Result, Store};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CacheRow {
    pub memory_mib: u32,
    /// When it first answered.
    pub started_at: Option<i64>,
}

impl Store {
    /// Adds the app's Redis or changes its memory.
    pub fn put_cache(&self, app: &str, memory_mib: u32, now: i64) -> Result<()> {
        self.conn().execute(
            "INSERT INTO caches (app_slug, memory_mib, created_at) VALUES (?1, ?2, ?3)
             ON CONFLICT (app_slug) DO UPDATE SET memory_mib = ?2",
            (app, memory_mib, now),
        )?;
        Ok(())
    }

    pub fn cache(&self, app: &str) -> Result<Option<CacheRow>> {
        Ok(self
            .conn()
            .query_row(
                "SELECT memory_mib, started_at FROM caches WHERE app_slug = ?1",
                [app],
                |r| {
                    Ok(CacheRow {
                        memory_mib: r.get(0)?,
                        started_at: r.get(1)?,
                    })
                },
            )
            .optional()?)
    }

    /// Records that it answers. The first time counts.
    pub fn set_cache_started(&self, app: &str, now: i64) -> Result<()> {
        self.conn().execute(
            "UPDATE caches SET started_at = coalesce(started_at, ?2) WHERE app_slug = ?1",
            (app, now),
        )?;
        Ok(())
    }

    /// Apps whose Redis should be running.
    pub fn started_caches(&self) -> Result<Vec<String>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT app_slug FROM caches WHERE started_at IS NOT NULL ORDER BY app_slug",
        )?;
        let rows = stmt.query_map([], |r| r.get(0))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Forgets the app's Redis and its password: there is no data that a
    /// later one would need it for.
    pub fn delete_cache(&self, app: &str) -> Result<bool> {
        let conn = self.conn();
        conn.execute(
            "DELETE FROM secrets WHERE scope = ?1",
            [format!("cache:{app}")],
        )?;
        Ok(conn.execute("DELETE FROM caches WHERE app_slug = ?1", [app])? == 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apps::{AppLimits, NewApp};

    #[test]
    fn a_cache_goes_with_its_app_and_takes_its_password_along() {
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
        assert_eq!(s.cache("blog").unwrap(), None);
        s.put_cache("blog", 64, 1).unwrap();
        assert!(s.started_caches().unwrap().is_empty());
        s.set_cache_started("blog", 2).unwrap();
        s.set_cache_started("blog", 3).unwrap();
        s.put_cache("blog", 128, 4).unwrap();
        let row = s.cache("blog").unwrap().unwrap();
        assert_eq!((row.memory_mib, row.started_at), (128, Some(2)));
        assert_eq!(s.started_caches().unwrap(), ["blog"]);
        s.put_secret("cache:blog", "password", b"x", 1).unwrap();
        s.delete_app("blog").unwrap();
        assert_eq!(s.cache("blog").unwrap(), None);
        assert_eq!(s.secret("cache:blog", "password").unwrap(), None);
        assert!(!s.delete_cache("blog").unwrap());
    }
}
