//! App databases (ADR-0019).

use rusqlite::OptionalExtension;

use crate::{Result, Store};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatabaseRow {
    /// `postgres` or `mariadb`.
    pub engine: String,
    pub size_mib: u32,
    pub memory_mib: u32,
    /// When the server first answered.
    pub started_at: Option<i64>,
    /// When the newest dump was made, and its size.
    pub dumped_at: Option<i64>,
    pub dump_bytes: Option<i64>,
    /// Why the last attempt to dump failed.
    pub dump_error: Option<String>,
}

impl Store {
    /// Adds the app's database or changes its memory. The engine and size
    /// of one that exists stay as they are.
    pub fn put_database(
        &self,
        app: &str,
        engine: &str,
        size_mib: u32,
        memory_mib: u32,
        now: i64,
    ) -> Result<()> {
        self.conn().execute(
            "INSERT INTO databases (app_slug, engine, size_mib, memory_mib, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (app_slug) DO UPDATE SET memory_mib = ?4",
            (app, engine, size_mib, memory_mib, now),
        )?;
        Ok(())
    }

    pub fn database(&self, app: &str) -> Result<Option<DatabaseRow>> {
        Ok(self
            .conn()
            .query_row(
                "SELECT size_mib, memory_mib, started_at, dumped_at, dump_bytes, dump_error, engine
                 FROM databases WHERE app_slug = ?1",
                [app],
                |r| {
                    Ok(DatabaseRow {
                        size_mib: r.get(0)?,
                        memory_mib: r.get(1)?,
                        started_at: r.get(2)?,
                        dumped_at: r.get(3)?,
                        dump_bytes: r.get(4)?,
                        dump_error: r.get(5)?,
                        engine: r.get(6)?,
                    })
                },
            )
            .optional()?)
    }

    /// Records that the server answers. The first time counts.
    pub fn set_database_started(&self, app: &str, now: i64) -> Result<()> {
        self.conn().execute(
            "UPDATE databases SET started_at = coalesce(started_at, ?2) WHERE app_slug = ?1",
            (app, now),
        )?;
        Ok(())
    }

    /// Apps whose database should be running.
    pub fn started_databases(&self) -> Result<Vec<String>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT app_slug FROM databases WHERE started_at IS NOT NULL ORDER BY app_slug",
        )?;
        let rows = stmt.query_map([], |r| r.get(0))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Records a new dump and its size, or why there is none. A failure
    /// leaves the last good one in place.
    pub fn record_dump(
        &self,
        app: &str,
        outcome: std::result::Result<i64, &str>,
        now: i64,
    ) -> Result<()> {
        let conn = self.conn();
        match outcome {
            Ok(bytes) => conn.execute(
                "UPDATE databases SET dumped_at = ?2, dump_bytes = ?3, dump_error = NULL
                 WHERE app_slug = ?1",
                (app, now, bytes),
            )?,
            Err(e) => conn.execute(
                "UPDATE databases SET dump_error = ?2 WHERE app_slug = ?1",
                (app, e.chars().take(1000).collect::<String>()),
            )?,
        };
        Ok(())
    }

    pub fn delete_database(&self, app: &str) -> Result<bool> {
        let sql = "DELETE FROM databases WHERE app_slug = ?1";
        Ok(self.conn().execute(sql, [app])? == 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apps::{AppLimits, NewApp};

    #[test]
    fn a_database_belongs_to_its_app() {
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
        assert_eq!(s.database("blog").unwrap(), None);
        s.put_database("blog", "mariadb", 1024, 256, 1).unwrap();
        assert!(s.started_databases().unwrap().is_empty());
        s.set_database_started("blog", 2).unwrap();
        s.set_database_started("blog", 3).unwrap();
        s.put_database("blog", "postgres", 9999, 512, 2).unwrap();
        s.record_dump("blog", Ok(77), 3).unwrap();
        s.record_dump("blog", Err("no space"), 4).unwrap();
        let row = s.database("blog").unwrap().unwrap();
        assert_eq!(row.engine, "mariadb");
        assert!(s.put_database("blog", "oracle", 1, 1, 1).is_err());
        assert_eq!(
            (row.size_mib, row.memory_mib, row.started_at),
            (1024, 512, Some(2))
        );
        assert_eq!((row.dumped_at, row.dump_bytes), (Some(3), Some(77)));
        assert_eq!(row.dump_error.as_deref(), Some("no space"));
        assert_eq!(s.started_databases().unwrap(), ["blog"]);
        s.delete_app("blog").unwrap();
        assert!(s.started_databases().unwrap().is_empty());
        assert!(!s.delete_database("blog").unwrap());
    }
}
