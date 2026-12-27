//! Changes to an existing app, and rollback deployments (ADR-0015).

use rusqlite::OptionalExtension;

use crate::apps::{AppLimits, is_unique_violation, state};
use crate::{Result, Store, StoreError};

/// What an edit replaces. The slug and the volume are not part of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AppSettings<'a> {
    pub source_json: &'a str,
    pub internal_port: u16,
    pub limits: AppLimits,
}

impl Store {
    /// Replaces the app's source, port and limits. Returns false if there
    /// is no such app. The running container is not touched.
    pub fn update_app(&self, slug: &str, new: &AppSettings<'_>, now: i64) -> Result<bool> {
        Ok(self.conn().execute(
            "UPDATE apps SET source_json = ?2, internal_port = ?3, limits_json = ?4,
             updated_at = ?5 WHERE slug = ?1",
            (
                slug,
                new.source_json,
                new.internal_port,
                serde_json::to_string(&new.limits)?,
                now,
            ),
        )? == 1)
    }

    /// Records the port a deploy found the app to listen on.
    pub fn set_internal_port(&self, slug: &str, port: u16) -> Result<bool> {
        Ok(self.conn().execute(
            "UPDATE apps SET internal_port = ?2 WHERE slug = ?1",
            (slug, port),
        )? == 1)
    }

    /// Replaces the app's domains. If another app has one of them, nothing
    /// changes. Returns false if there is no such app.
    pub fn set_app_domains(&self, slug: &str, domains: &[String], now: i64) -> Result<bool> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let found = tx.execute(
            "UPDATE apps SET updated_at = ?2 WHERE slug = ?1",
            (slug, now),
        )?;
        if found == 0 {
            return Ok(false);
        }
        tx.execute("DELETE FROM app_domains WHERE app_slug = ?1", [slug])?;
        for host in domains {
            tx.execute(
                "INSERT INTO app_domains (hostname, app_slug) VALUES (?1, ?2)",
                (host, slug),
            )
            .map_err(|e| {
                if is_unique_violation(&e) {
                    StoreError::AlreadyExists(format!("domain {host}"))
                } else {
                    e.into()
                }
            })?;
        }
        tx.commit()?;
        Ok(true)
    }

    /// The app that has this domain.
    pub fn domain_owner(&self, host: &str) -> Result<Option<String>> {
        Ok(self
            .conn()
            .query_row(
                "SELECT app_slug FROM app_domains WHERE hostname = ?1",
                [host],
                |r| r.get(0),
            )
            .optional()?)
    }

    /// Records whether the owner wants the app to be down.
    pub fn set_app_stopped(&self, slug: &str, stopped: bool, now: i64) -> Result<bool> {
        Ok(self.conn().execute(
            "UPDATE apps SET stopped = ?2, updated_at = ?3 WHERE slug = ?1",
            (slug, stopped, now),
        )? == 1)
    }

    /// Starts a deployment that repeats `from`, keeping its commit.
    pub fn create_rollback(&self, app: &str, from: i64, now: i64) -> Result<i64> {
        let conn = self.conn();
        conn.execute(
            "INSERT INTO deployments (app_slug, state, created_at, source_commit, rollback_of)
             VALUES (?1, ?2, ?3,
                (SELECT source_commit FROM deployments WHERE id = ?4 AND app_slug = ?1), ?4)",
            (app, state::PENDING, now, from),
        )?;
        Ok(conn.last_insert_rowid())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apps::{NewApp, Placement};

    fn store() -> Store {
        let s = Store::open_in_memory().unwrap();
        for slug in ["blog", "shop"] {
            s.create_app(
                &NewApp {
                    slug,
                    source_json: r#"{"kind":"oci_image","reference":"nginx:1.27"}"#,
                    internal_port: 8080,
                    limits: AppLimits::default(),
                    domains: &[format!("{slug}.example.com")],
                    volume: None,
                },
                1,
            )
            .unwrap();
        }
        s
    }

    #[test]
    fn settings_are_replaced() {
        let s = store();
        let limits = AppLimits {
            memory_mib: 512,
            ..AppLimits::default()
        };
        let new = AppSettings {
            source_json: r#"{"kind":"oci_image","reference":"nginx:1.28"}"#,
            internal_port: 9000,
            limits,
        };
        assert!(s.update_app("blog", &new, 2).unwrap());
        assert!(!s.update_app("none", &new, 2).unwrap());
        let row = s.app("blog").unwrap().unwrap();
        assert_eq!((row.internal_port, row.limits), (9000, limits));
        assert_eq!(row.source_json, new.source_json);
        assert_eq!(row.domains, ["blog.example.com"]);
        assert_eq!(s.app("shop").unwrap().unwrap().internal_port, 8080);
        assert!(s.set_internal_port("blog", 3000).unwrap());
        assert!(!s.set_internal_port("none", 3000).unwrap());
        assert_eq!(s.app("blog").unwrap().unwrap().internal_port, 3000);
        assert_eq!(s.app("shop").unwrap().unwrap().internal_port, 8080);
    }

    #[test]
    fn a_taken_domain_changes_nothing() {
        let s = store();
        let list = |names: &[&str]| names.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>();
        assert!(matches!(
            s.set_app_domains("blog", &list(&["new.example.com", "shop.example.com"]), 2),
            Err(StoreError::AlreadyExists(_))
        ));
        assert_eq!(
            s.app("blog").unwrap().unwrap().domains,
            ["blog.example.com"]
        );
        let new = list(&["blog.example.com", "www.example.com"]);
        assert!(s.set_app_domains("blog", &new, 3).unwrap());
        assert_eq!(s.app("blog").unwrap().unwrap().domains, new);
        // A domain that was given up is free for another app.
        assert!(s.set_app_domains("blog", &new[1..], 4).unwrap());
        assert!(s.set_app_domains("shop", &new[..1], 5).unwrap());
        assert!(!s.set_app_domains("none", &new, 6).unwrap());
    }

    #[test]
    fn a_deployment_can_be_repeated_after_it_was_live() {
        let s = store();
        let place = Placement {
            image: "nginx@sha256:a",
            digest: "sha256:a",
            container_port: 8080,
        };
        let d1 = s.create_deployment("blog", 1).unwrap();
        s.start_build(d1, Some("c0ffee")).unwrap();
        assert!(!s.deployment(d1).unwrap().unwrap().can_roll_back());
        s.assign_port(d1, &place, &(20000..=20009)).unwrap();
        s.promote_deployment("blog", d1, 2).unwrap();
        assert!(!s.deployment(d1).unwrap().unwrap().can_roll_back());
        let d2 = s.create_deployment("blog", 3).unwrap();
        s.assign_port(d2, &place, &(20000..=20009)).unwrap();
        s.promote_deployment("blog", d2, 4).unwrap();
        let old = s.deployment(d1).unwrap().unwrap();
        assert!(old.can_roll_back());
        assert_eq!(old.container_port, Some(8080));

        let d3 = s.create_rollback("blog", d1, 5).unwrap();
        let row = s.deployment(d3).unwrap().unwrap();
        assert_eq!(row.rollback_of, Some(d1));
        assert_eq!(row.source_commit.as_deref(), Some("c0ffee"));
    }

    #[test]
    fn a_new_version_ends_a_stop() {
        let s = store();
        assert!(s.set_app_stopped("blog", true, 2).unwrap());
        assert!(!s.set_app_stopped("none", true, 2).unwrap());
        assert!(s.app("blog").unwrap().unwrap().stopped);
        assert!(!s.app("shop").unwrap().unwrap().stopped);
        let id = s.create_deployment("blog", 3).unwrap();
        s.fail_deployment(id, "no", 4).unwrap();
        assert!(s.app("blog").unwrap().unwrap().stopped);
        s.promote_deployment("blog", id, 5).unwrap();
        assert!(!s.app("blog").unwrap().unwrap().stopped);
    }

    #[test]
    fn migration_fills_in_what_earlier_deployments_ran() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(
            r#"CREATE TABLE apps (slug TEXT, source_json TEXT, internal_port INTEGER);
               CREATE TABLE deployments (id INTEGER PRIMARY KEY, app_slug TEXT,
                   image_digest TEXT, source_commit TEXT);
               INSERT INTO apps VALUES
                   ('web', '{"kind":"oci_image","reference":"r.io:5000/a/web:1"}', 80),
                   ('pin', '{"kind":"oci_image","reference":"web@sha256:c"}', 81),
                   ('git', '{"kind":"static_site","url":"u","branch":"b"}', 82);
               INSERT INTO deployments VALUES
                   (1, 'web', 'sha256:a', NULL), (2, 'git', 'sha256:b', 'c0ffee'),
                   (3, 'pin', 'sha256:c', NULL), (4, 'git', NULL, 'c0ffee');"#,
        )
        .unwrap();
        conn.execute_batch(include_str!("../../../migrations/state/0007_rollback.sql"))
            .unwrap();
        let mut stmt = conn
            .prepare("SELECT image, container_port FROM deployments ORDER BY id")
            .unwrap();
        let rows: Vec<(Option<String>, Option<u16>)> = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<std::result::Result<_, _>>()
            .unwrap();
        assert_eq!(
            rows,
            [
                (Some("r.io:5000/a/web:1@sha256:a".into()), Some(80)),
                (Some("keelhost.invalid/git@sha256:b".into()), Some(82)),
                (Some("web@sha256:c".into()), Some(81)),
                (None, None),
            ]
        );
    }
}
