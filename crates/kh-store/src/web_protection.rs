//! The web protection of each app (ADR-0029).

use rusqlite::OptionalExtension;

use crate::{Result, Store};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebProtectionRow {
    pub enabled: bool,
    /// Addresses and networks; empty means everyone.
    pub allow_from: Vec<String>,
}

impl Default for WebProtectionRow {
    fn default() -> Self {
        Self {
            enabled: true,
            allow_from: Vec::new(),
        }
    }
}

impl Store {
    pub fn web_protection(&self, slug: &str) -> Result<WebProtectionRow> {
        let row = self
            .conn()
            .query_row(
                "SELECT enabled, allow_from_json FROM app_web_protection WHERE app_slug = ?1",
                [slug],
                |r| Ok((r.get::<_, bool>(0)?, r.get::<_, String>(1)?)),
            )
            .optional()?;
        let Some((enabled, allow_from)) = row else {
            return Ok(WebProtectionRow::default());
        };
        Ok(WebProtectionRow {
            enabled,
            allow_from: serde_json::from_str(&allow_from)?,
        })
    }

    pub fn set_web_protection(&self, slug: &str, new: &WebProtectionRow, now: i64) -> Result<()> {
        self.conn().execute(
            "INSERT INTO app_web_protection (app_slug, enabled, allow_from_json, updated_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (app_slug) DO UPDATE SET enabled = excluded.enabled,
                allow_from_json = excluded.allow_from_json, updated_at = excluded.updated_at",
            (
                slug,
                new.enabled,
                serde_json::to_string(&new.allow_from)?,
                now,
            ),
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use crate::apps::{AppLimits, NewApp};

    #[test]
    fn apps_are_protected_until_told_otherwise() {
        let s = Store::open_in_memory().unwrap();
        let app = NewApp {
            slug: "blog",
            source_json: "{}",
            internal_port: 8080,
            limits: AppLimits::default(),
            domains: &["blog.example.com".to_owned()],
            volume: None,
        };
        s.create_app(&app, 1).unwrap();
        assert!(s.web_protection("blog").unwrap().enabled);
        let new = WebProtectionRow {
            enabled: false,
            allow_from: vec!["203.0.113.0/24".into()],
        };
        s.set_web_protection("blog", &new, 2).unwrap();
        assert_eq!(s.web_protection("blog").unwrap(), new);
        // A new app of the same name does not inherit it.
        s.delete_app("blog").unwrap();
        s.create_app(&app, 3).unwrap();
        assert_eq!(
            s.web_protection("blog").unwrap(),
            WebProtectionRow::default()
        );
    }
}
