//! Tokens for scripts that call the API (ADR-0034). Stored only as hashes;
//! what a right allows is decided in `kh-policy` and `kh-api`.

use rusqlite::{OptionalExtension, Row};

use crate::{Result, Store, StoreError};

#[derive(Debug, Clone, Copy)]
pub struct NewApiToken<'a> {
    pub token_hash: &'a str,
    pub user_id: i64,
    pub name: &'a str,
    pub rights: &'a [&'a str],
    /// `None` for every app. These must exist.
    pub apps: Option<&'a [String]>,
    pub expires_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiTokenRow {
    /// Names the token in the API; says nothing about its secret.
    pub public_id: String,
    pub user_id: i64,
    pub name: String,
    pub rights: Vec<String>,
    /// `None` for every app. Apps that were deleted are not in it.
    pub apps: Option<Vec<String>>,
    pub created_at: i64,
    pub expires_at: i64,
    pub last_used_at: Option<i64>,
}

const COLUMNS: &str = "t.public_id, t.user_id, t.name, t.rights_json, t.all_apps, \
     (SELECT json_group_array(a.app_slug ORDER BY a.app_slug) FROM api_token_apps a
          WHERE a.token_id = t.id), \
     t.created_at, t.expires_at, t.last_used_at FROM api_tokens t";

/// A row with its two JSON columns still as text.
struct Raw {
    row: ApiTokenRow,
    rights: String,
    apps: Option<String>,
}

fn read(r: &Row<'_>) -> rusqlite::Result<Raw> {
    let all_apps: bool = r.get(4)?;
    let apps: String = r.get(5)?;
    Ok(Raw {
        row: ApiTokenRow {
            public_id: r.get(0)?,
            user_id: r.get(1)?,
            name: r.get(2)?,
            rights: Vec::new(),
            apps: None,
            created_at: r.get(6)?,
            expires_at: r.get(7)?,
            last_used_at: r.get(8)?,
        },
        rights: r.get(3)?,
        apps: (!all_apps).then_some(apps),
    })
}

impl Raw {
    fn parse(self) -> Result<ApiTokenRow> {
        let apps = self.apps.map(|a| serde_json::from_str(&a)).transpose()?;
        Ok(ApiTokenRow {
            rights: serde_json::from_str(&self.rights)?,
            apps,
            ..self.row
        })
    }
}

impl Store {
    /// Saves a token and returns its public id. A user has no two tokens
    /// with one name.
    pub fn create_api_token(&self, new: &NewApiToken<'_>, now: i64) -> Result<String> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let id: Option<(i64, String)> = tx
            .query_row(
                "INSERT INTO api_tokens (public_id, user_id, token_hash, name, rights_json,
                                         all_apps, created_at, expires_at)
                 VALUES (lower(hex(randomblob(8))), ?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT(user_id, name) DO NOTHING
                 RETURNING id, public_id",
                (
                    new.user_id,
                    new.token_hash,
                    new.name,
                    serde_json::to_string(new.rights)?,
                    new.apps.is_none(),
                    now,
                    new.expires_at,
                ),
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((id, public_id)) = id else {
            return Err(StoreError::AlreadyExists(format!(
                "an API token named {}",
                new.name
            )));
        };
        for app in new.apps.unwrap_or_default() {
            tx.execute(
                "INSERT INTO api_token_apps (token_id, app_slug) VALUES (?1, ?2)",
                (id, app),
            )?;
        }
        tx.commit()?;
        Ok(public_id)
    }

    /// Looks a token up by its hash. The caller checks `expires_at`.
    pub fn api_token(&self, token_hash: &str) -> Result<Option<ApiTokenRow>> {
        let sql = format!("SELECT {COLUMNS} WHERE t.token_hash = ?1");
        let raw = self.conn().query_row(&sql, [token_hash], read).optional()?;
        raw.map(Raw::parse).transpose()
    }

    /// Newest first, expired ones too.
    pub fn api_tokens(&self, user_id: i64) -> Result<Vec<ApiTokenRow>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(&format!(
            "SELECT {COLUMNS} WHERE t.user_id = ?1 ORDER BY t.id DESC"
        ))?;
        let rows = stmt.query_map([user_id], read)?;
        rows.map(|r| r.map_err(StoreError::from).and_then(Raw::parse))
            .collect()
    }

    pub fn touch_api_token(&self, public_id: &str, now: i64) -> Result<()> {
        self.conn().execute(
            "UPDATE api_tokens SET last_used_at = ?2 WHERE public_id = ?1",
            (public_id, now),
        )?;
        Ok(())
    }

    /// Ends one token and returns its name.
    pub fn delete_api_token(&self, user_id: i64, public_id: &str) -> Result<String> {
        self.conn()
            .query_row(
                "DELETE FROM api_tokens WHERE user_id = ?1 AND public_id = ?2 RETURNING name",
                (user_id, public_id),
                |r| r.get(0),
            )
            .optional()?
            .ok_or_else(|| StoreError::NotFound("API token".into()))
    }

    /// Ends every token on this server and returns how many there were.
    pub fn delete_api_tokens(&self) -> Result<usize> {
        Ok(self.conn().execute("DELETE FROM api_tokens", [])?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apps::{AppLimits, NewApp};

    fn store() -> (Store, i64) {
        let s = Store::open_in_memory().unwrap();
        s.create_bootstrap_token("bt", 100).unwrap();
        let id = s
            .create_first_user("bt", "owner", "h", b"s", &[], 10)
            .unwrap();
        add_app(&s, "blog");
        add_app(&s, "shop");
        (s, id)
    }

    fn add_app(s: &Store, slug: &str) {
        let new = NewApp {
            slug,
            source_json: "{}",
            internal_port: 80,
            limits: AppLimits::default(),
            domains: &[format!("{slug}.example.com")],
            volume: None,
        };
        s.create_app(&new, 10).unwrap();
    }

    fn token<'a>(user_id: i64, name: &'a str, apps: Option<&'a [String]>) -> NewApiToken<'a> {
        NewApiToken {
            token_hash: name,
            user_id,
            name,
            rights: &["read", "deploy"],
            apps,
            expires_at: 500,
        }
    }

    #[test]
    fn tokens_are_found_by_hash_and_ended_by_id() {
        let (s, id) = store();
        let public = s.create_api_token(&token(id, "ci", None), 20).unwrap();
        assert_eq!(public.len(), 16);
        let row = s.api_token("ci").unwrap().unwrap();
        assert_eq!(row.rights, ["read", "deploy"]);
        assert_eq!((row.apps, row.last_used_at), (None, None));
        s.touch_api_token(&public, 30).unwrap();
        assert_eq!(s.api_tokens(id).unwrap()[0].last_used_at, Some(30));

        let again = s.create_api_token(&token(id, "ci", None), 20);
        assert!(matches!(again, Err(StoreError::AlreadyExists(_))));
        assert!(s.delete_api_token(id + 1, &public).is_err(), "not theirs");
        assert_eq!(s.delete_api_token(id, &public).unwrap(), "ci");
        assert!(s.api_token("ci").unwrap().is_none());
        assert!(s.delete_api_token(id, &public).is_err());
    }

    #[test]
    fn a_deleted_app_leaves_the_token_for_good() {
        let (s, id) = store();
        let apps = ["shop".to_owned(), "blog".to_owned()];
        s.create_api_token(&token(id, "ci", Some(&apps)), 20)
            .unwrap();
        let apps = |s: &Store| s.api_token("ci").unwrap().unwrap().apps;
        assert_eq!(apps(&s), Some(vec!["blog".into(), "shop".into()]));
        for slug in ["blog", "shop"] {
            s.delete_app(slug).unwrap();
        }
        assert_eq!(apps(&s), Some(vec![]), "for no app, not for every app");
        add_app(&s, "blog");
        assert_eq!(apps(&s), Some(vec![]), "a new app with the old name");
    }

    #[test]
    fn a_token_for_an_app_that_is_gone_is_not_made() {
        let (s, id) = store();
        let apps = ["nope".to_owned()];
        assert!(
            s.create_api_token(&token(id, "ci", Some(&apps)), 20)
                .is_err()
        );
        assert!(s.api_tokens(id).unwrap().is_empty());
    }
}
