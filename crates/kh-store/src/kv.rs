//! Encrypted secrets (sealed by `kh-secrets`; this crate never sees
//! plaintext) and plain settings.

use rusqlite::OptionalExtension;

use crate::{Result, Store};

impl Store {
    pub fn put_secret(&self, scope: &str, name: &str, sealed: &[u8], now: i64) -> Result<()> {
        self.conn().execute(
            "INSERT INTO secrets (scope, name, sealed, updated_at) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(scope, name) DO UPDATE SET sealed = ?3, updated_at = ?4",
            (scope, name, sealed, now),
        )?;
        Ok(())
    }

    pub fn secret(&self, scope: &str, name: &str) -> Result<Option<Vec<u8>>> {
        Ok(self
            .conn()
            .query_row(
                "SELECT sealed FROM secrets WHERE scope = ?1 AND name = ?2",
                (scope, name),
                |r| r.get(0),
            )
            .optional()?)
    }

    /// (name, sealed) pairs for a scope, ordered by name.
    pub fn secrets(&self, scope: &str) -> Result<Vec<(String, Vec<u8>)>> {
        let conn = self.conn();
        let mut stmt =
            conn.prepare("SELECT name, sealed FROM secrets WHERE scope = ?1 ORDER BY name")?;
        let rows = stmt.query_map([scope], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// (name, last change) pairs for a scope, without the sealed values.
    pub fn secret_names(&self, scope: &str) -> Result<Vec<(String, i64)>> {
        let conn = self.conn();
        let mut stmt =
            conn.prepare("SELECT name, updated_at FROM secrets WHERE scope = ?1 ORDER BY name")?;
        let rows = stmt.query_map([scope], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn delete_secret(&self, scope: &str, name: &str) -> Result<bool> {
        Ok(self.conn().execute(
            "DELETE FROM secrets WHERE scope = ?1 AND name = ?2",
            (scope, name),
        )? == 1)
    }

    pub fn setting(&self, key: &str) -> Result<Option<String>> {
        Ok(self
            .conn()
            .query_row("SELECT value FROM settings WHERE key = ?1", [key], |r| {
                r.get(0)
            })
            .optional()?)
    }

    pub fn set_setting(&self, key: &str, value: &str) -> Result<()> {
        self.conn().execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = ?2",
            (key, value),
        )?;
        Ok(())
    }

    pub fn delete_setting(&self, key: &str) -> Result<()> {
        self.conn()
            .execute("DELETE FROM settings WHERE key = ?1", [key])?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secrets_and_settings() {
        let s = Store::open_in_memory().unwrap();
        s.put_secret("app:blog", "B", b"x", 1).unwrap();
        s.put_secret("app:blog", "A", b"y", 1).unwrap();
        s.put_secret("app:blog", "A", b"z", 2).unwrap();
        assert_eq!(
            s.secrets("app:blog").unwrap(),
            [
                ("A".to_owned(), b"z".to_vec()),
                ("B".to_owned(), b"x".to_vec())
            ]
        );
        assert_eq!(
            s.secret_names("app:blog").unwrap(),
            [("A".to_owned(), 2), ("B".to_owned(), 1)]
        );
        assert!(s.delete_secret("app:blog", "A").unwrap());
        assert_eq!(s.secret("app:blog", "A").unwrap(), None);
        s.set_setting("server.public_ipv4", "203.0.113.7").unwrap();
        assert_eq!(
            s.setting("server.public_ipv4").unwrap().as_deref(),
            Some("203.0.113.7")
        );
    }
}
