//! Apps, their domains, and deployments.

use std::ops::RangeInclusive;

use rusqlite::{OptionalExtension, Row};
use serde::{Deserialize, Serialize};

use crate::{Result, Store, StoreError};

/// Container limits for an app.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppLimits {
    pub memory_mib: u32,
    pub cpu_millis: u32,
    pub pids: u32,
}

impl Default for AppLimits {
    fn default() -> Self {
        Self {
            memory_mib: 256,
            cpu_millis: 500,
            pids: 256,
        }
    }
}

/// An app's persistent volume (ADR-0012): where it is mounted in the
/// container, and its fixed size, which is also its disk quota.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppVolume {
    pub path: String,
    pub size_mib: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppRow {
    pub slug: String,
    /// `kh_core::Source` as JSON.
    pub source_json: String,
    pub internal_port: u16,
    pub limits: AppLimits,
    pub domains: Vec<String>,
    pub volume: Option<AppVolume>,
    /// The owner stopped the app on purpose.
    pub stopped: bool,
    pub created_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewApp<'a> {
    pub slug: &'a str,
    pub source_json: &'a str,
    pub internal_port: u16,
    pub limits: AppLimits,
    pub domains: &'a [String],
    pub volume: Option<&'a AppVolume>,
}

/// Deployment states as stored (`kh_core::DeploymentState`, snake_case).
pub mod state {
    pub const PENDING: &str = "pending";
    /// Cloning the source and building the image.
    pub const BUILDING: &str = "building";
    pub const STARTING: &str = "starting";
    pub const LIVE: &str = "live";
    pub const FAILED: &str = "failed";
    pub const SUPERSEDED: &str = "rolled_back";
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeploymentRow {
    pub id: i64,
    pub app_slug: String,
    pub state: String,
    pub image_digest: Option<String>,
    pub host_port: Option<u16>,
    pub error: Option<String>,
    pub created_at: i64,
    pub finished_at: Option<i64>,
    /// The Git commit a build deployment was made from.
    pub source_commit: Option<String>,
    /// The image that ran, with its digest. Absent until it has one.
    pub image: Option<String>,
    /// The port the app listened on inside the container.
    pub container_port: Option<u16>,
    /// The deployment this one repeats, for a rollback.
    pub rollback_of: Option<i64>,
    /// The cleanup has given up its image.
    pub image_cleaned: bool,
}

/// What the name of every image built on this server begins with.
pub const BUILT_IMAGE_PREFIX: &str = "keelhost.invalid/";

impl DeploymentRow {
    /// Only a version that was live and has been replaced can be run again,
    /// and only while its image can be had: no registry has one that was
    /// built here.
    pub fn can_roll_back(&self) -> bool {
        let image = self.image.as_deref();
        self.state == state::SUPERSEDED
            && self.container_port.is_some()
            && image.is_some_and(|i| !(self.image_cleaned && i.starts_with(BUILT_IMAGE_PREFIX)))
    }
}

/// What a deployment runs, recorded when it gets its host port.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Placement<'a> {
    /// The image with its digest.
    pub image: &'a str,
    pub digest: &'a str,
    pub container_port: u16,
}

fn deployment(r: &Row<'_>) -> rusqlite::Result<DeploymentRow> {
    Ok(DeploymentRow {
        id: r.get(0)?,
        app_slug: r.get(1)?,
        state: r.get(2)?,
        image_digest: r.get(3)?,
        host_port: r.get(4)?,
        error: r.get(5)?,
        created_at: r.get(6)?,
        finished_at: r.get(7)?,
        source_commit: r.get(8)?,
        image: r.get(9)?,
        container_port: r.get(10)?,
        rollback_of: r.get(11)?,
        image_cleaned: r.get(12)?,
    })
}

const DEPLOYMENT_COLS: &str = "id, app_slug, state, image_digest, host_port, error, created_at, \
     finished_at, source_commit, image, container_port, rollback_of, image_cleaned";

pub(crate) fn is_unique_violation(e: &rusqlite::Error) -> bool {
    matches!(e, rusqlite::Error::SqliteFailure(f, _)
        if f.extended_code.get() == rusqlite::ffi::SQLITE_CONSTRAINT_PRIMARYKEY
            || f.extended_code.get() == rusqlite::ffi::SQLITE_CONSTRAINT_UNIQUE)
}

impl Store {
    pub fn create_app(&self, app: &NewApp<'_>, now: i64) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        tx.execute(
            "INSERT INTO apps (slug, source_json, internal_port, limits_json, volume_json,
             created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)",
            (
                app.slug,
                app.source_json,
                app.internal_port,
                serde_json::to_string(&app.limits)?,
                app.volume.map(serde_json::to_string).transpose()?,
                now,
            ),
        )
        .map_err(|e| {
            if is_unique_violation(&e) {
                StoreError::AlreadyExists(format!("app {}", app.slug))
            } else {
                e.into()
            }
        })?;
        for host in app.domains {
            tx.execute(
                "INSERT INTO app_domains (hostname, app_slug) VALUES (?1, ?2)",
                (host, app.slug),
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
        Ok(())
    }

    pub fn app(&self, slug: &str) -> Result<Option<AppRow>> {
        let conn = self.conn();
        let row = conn
            .query_row(
                "SELECT slug, source_json, internal_port, limits_json, created_at, volume_json, stopped
                 FROM apps WHERE slug = ?1",
                [slug],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, u16>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, i64>(4)?,
                        r.get::<_, Option<String>>(5)?,
                        r.get::<_, bool>(6)?,
                    ))
                },
            )
            .optional()?;
        let Some((slug, source_json, internal_port, limits_json, created_at, volume_json, stopped)) =
            row
        else {
            return Ok(None);
        };
        let mut stmt =
            conn.prepare("SELECT hostname FROM app_domains WHERE app_slug = ?1 ORDER BY hostname")?;
        let domains = stmt
            .query_map([&slug], |r| r.get(0))?
            .collect::<std::result::Result<_, _>>()?;
        Ok(Some(AppRow {
            slug,
            source_json,
            internal_port,
            limits: serde_json::from_str(&limits_json)?,
            domains,
            volume: volume_json
                .as_deref()
                .map(serde_json::from_str)
                .transpose()?,
            stopped,
            created_at,
        }))
    }

    /// Sets or replaces the app's volume. Returns false if there is no
    /// such app. Callers do not change the size of a volume that exists.
    pub fn set_app_volume(&self, slug: &str, volume: &AppVolume, now: i64) -> Result<bool> {
        Ok(self.conn().execute(
            "UPDATE apps SET volume_json = ?2, updated_at = ?3 WHERE slug = ?1",
            (slug, serde_json::to_string(volume)?, now),
        )? == 1)
    }

    pub fn app_slugs(&self) -> Result<Vec<String>> {
        let conn = self.conn();
        let mut stmt = conn.prepare("SELECT slug FROM apps ORDER BY slug")?;
        let rows = stmt.query_map([], |r| r.get(0))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn delete_app(&self, slug: &str) -> Result<bool> {
        let conn = self.conn();
        conn.execute(
            "DELETE FROM secrets WHERE scope IN (?1, ?2, ?3, ?4)",
            ["app", "git", "cache", "hook"].map(|kind| format!("{kind}:{slug}")),
        )?;
        Ok(conn.execute("DELETE FROM apps WHERE slug = ?1", [slug])? == 1)
    }

    pub fn create_deployment(&self, app: &str, now: i64) -> Result<i64> {
        let conn = self.conn();
        conn.execute(
            "INSERT INTO deployments (app_slug, state, created_at) VALUES (?1, ?2, ?3)",
            (app, state::PENDING, now),
        )?;
        Ok(conn.last_insert_rowid())
    }

    pub fn deployment(&self, id: i64) -> Result<Option<DeploymentRow>> {
        let sql = format!("SELECT {DEPLOYMENT_COLS} FROM deployments WHERE id = ?1");
        Ok(self.conn().query_row(&sql, [id], deployment).optional()?)
    }

    /// Newest first.
    pub fn deployments(&self, app: &str, limit: u32) -> Result<Vec<DeploymentRow>> {
        let conn = self.conn();
        let sql = format!(
            "SELECT {DEPLOYMENT_COLS} FROM deployments WHERE app_slug = ?1 ORDER BY id DESC LIMIT ?2"
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map((app, limit), deployment)?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn live_deployment(&self, app: &str) -> Result<Option<DeploymentRow>> {
        let sql = format!(
            "SELECT {DEPLOYMENT_COLS} FROM deployments WHERE app_slug = ?1 AND state = ?2
             ORDER BY id DESC LIMIT 1"
        );
        Ok(self
            .conn()
            .query_row(&sql, (app, state::LIVE), deployment)
            .optional()?)
    }

    /// Gives the deployment the lowest port in `range` that no starting or
    /// live deployment holds, records what it runs and marks it starting.
    pub fn assign_port(
        &self,
        id: i64,
        run: &Placement<'_>,
        range: &RangeInclusive<u16>,
    ) -> Result<u16> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let used: Vec<u16> = {
            let mut stmt = tx.prepare(
                "SELECT host_port FROM deployments
                 WHERE host_port IS NOT NULL AND state IN (?1, ?2) ORDER BY host_port",
            )?;
            let rows = stmt.query_map((state::STARTING, state::LIVE), |r| r.get(0))?;
            rows.collect::<std::result::Result<_, _>>()?
        };
        let port = range
            .clone()
            .find(|p| used.binary_search(p).is_err())
            .ok_or(StoreError::NoFreePort)?;
        tx.execute(
            "UPDATE deployments SET state = ?2, image_digest = ?3, host_port = ?4, image = ?5,
             container_port = ?6 WHERE id = ?1",
            (
                id,
                state::STARTING,
                run.digest,
                port,
                run.image,
                run.container_port,
            ),
        )?;
        tx.commit()?;
        Ok(port)
    }

    /// Marks `id` live and any other live deployment of the app superseded.
    /// Returns the superseded deployments.
    pub fn promote_deployment(&self, app: &str, id: i64, now: i64) -> Result<Vec<DeploymentRow>> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let previous: Vec<DeploymentRow> = {
            let sql = format!(
                "SELECT {DEPLOYMENT_COLS} FROM deployments WHERE app_slug = ?1 AND state = ?2 AND id != ?3"
            );
            let mut stmt = tx.prepare(&sql)?;
            let rows = stmt.query_map((app, state::LIVE, id), deployment)?;
            rows.collect::<std::result::Result<_, _>>()?
        };
        tx.execute(
            "UPDATE deployments SET state = ?3, finished_at = ?4
             WHERE app_slug = ?1 AND state = ?2 AND id != ?5",
            (app, state::LIVE, state::SUPERSEDED, now, id),
        )?;
        tx.execute(
            "UPDATE deployments SET state = ?2, finished_at = ?3 WHERE id = ?1",
            (id, state::LIVE, now),
        )?;
        // A new version runs, so the app is no longer stopped.
        tx.execute("UPDATE apps SET stopped = 0 WHERE slug = ?1", [app])?;
        tx.commit()?;
        Ok(previous)
    }

    /// Marks a deployment as building, from `commit` if it comes from Git.
    pub fn start_build(&self, id: i64, commit: Option<&str>) -> Result<()> {
        self.conn().execute(
            "UPDATE deployments SET state = ?2, source_commit = ?3 WHERE id = ?1",
            (id, state::BUILDING, commit),
        )?;
        Ok(())
    }

    pub fn set_build_log(&self, id: i64, log: &str) -> Result<()> {
        self.conn().execute(
            "UPDATE deployments SET build_log = ?2 WHERE id = ?1",
            (id, log),
        )?;
        Ok(())
    }

    /// The build output of a deployment, if it was built here.
    pub fn build_log(&self, app: &str, id: i64) -> Result<Option<String>> {
        Ok(self
            .conn()
            .query_row(
                "SELECT build_log FROM deployments WHERE id = ?1 AND app_slug = ?2",
                (id, app),
                |r| r.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten())
    }

    pub fn fail_deployment(&self, id: i64, error: &str, now: i64) -> Result<()> {
        self.conn().execute(
            "UPDATE deployments SET state = ?2, error = ?3, finished_at = ?4 WHERE id = ?1",
            (id, state::FAILED, error, now),
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(s: &Store, slug: &str, domains: &[&str]) -> Result<()> {
        let domains: Vec<String> = domains.iter().map(|d| (*d).to_owned()).collect();
        s.create_app(
            &NewApp {
                slug,
                source_json: r#"{"kind":"oci_image","reference":"nginx:1.27"}"#,
                internal_port: 8080,
                limits: AppLimits::default(),
                domains: &domains,
                volume: None,
            },
            1,
        )
    }

    fn placement(digest: &str) -> Placement<'_> {
        Placement {
            image: "nginx",
            digest,
            container_port: 8080,
        }
    }

    #[test]
    fn volumes_are_stored_with_the_app() {
        let s = Store::open_in_memory().unwrap();
        app(&s, "blog", &[]).unwrap();
        assert_eq!(s.app("blog").unwrap().unwrap().volume, None);
        let v = AppVolume {
            path: "/data".into(),
            size_mib: 1024,
        };
        assert!(s.set_app_volume("blog", &v, 2).unwrap());
        assert!(!s.set_app_volume("shop", &v, 2).unwrap());
        assert_eq!(s.app("blog").unwrap().unwrap().volume, Some(v));
    }

    #[test]
    fn apps_and_domains_are_unique() {
        let s = Store::open_in_memory().unwrap();
        app(&s, "blog", &["blog.example.com"]).unwrap();
        assert!(matches!(
            app(&s, "blog", &[]),
            Err(StoreError::AlreadyExists(_))
        ));
        assert!(matches!(
            app(&s, "shop", &["blog.example.com"]),
            Err(StoreError::AlreadyExists(_))
        ));
        // The failed insert rolled back: no half-created "shop".
        assert!(s.app("shop").unwrap().is_none());
        let row = s.app("blog").unwrap().unwrap();
        assert_eq!(row.domains, ["blog.example.com"]);
        assert_eq!(row.limits, AppLimits::default());
        assert!(s.delete_app("blog").unwrap());
        assert!(s.app_slugs().unwrap().is_empty());
    }

    #[test]
    fn ports_are_allocated_and_promotion_supersedes() {
        let s = Store::open_in_memory().unwrap();
        app(&s, "blog", &[]).unwrap();
        let range = 20000..=20001;
        let d1 = s.create_deployment("blog", 1).unwrap();
        assert_eq!(
            s.assign_port(d1, &placement("sha256:a"), &range).unwrap(),
            20000
        );
        assert!(s.promote_deployment("blog", d1, 2).unwrap().is_empty());
        let d2 = s.create_deployment("blog", 3).unwrap();
        assert_eq!(
            s.assign_port(d2, &placement("sha256:b"), &range).unwrap(),
            20001
        );
        let d3 = s.create_deployment("blog", 4).unwrap();
        assert!(matches!(
            s.assign_port(d3, &placement("sha256:c"), &range),
            Err(StoreError::NoFreePort)
        ));
        let old = s.promote_deployment("blog", d2, 5).unwrap();
        assert_eq!(old.iter().map(|d| d.id).collect::<Vec<_>>(), [d1]);
        assert_eq!(s.live_deployment("blog").unwrap().unwrap().id, d2);
        // d1's port is free again.
        assert_eq!(
            s.assign_port(d3, &placement("sha256:c"), &range).unwrap(),
            20000
        );
        s.fail_deployment(d3, "health check failed", 6).unwrap();
        assert_eq!(s.deployment(d3).unwrap().unwrap().state, state::FAILED);
    }
}
