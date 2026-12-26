//! Passkeys (WebAuthn credentials). The rules for accepting one live in
//! `kh-secrets::passkey`; this module only keeps them.

use rusqlite::OptionalExtension;

use crate::{Result, Store, StoreError};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewPasskey {
    pub name: String,
    /// The host name it was made for.
    pub rp_id: String,
    pub credential_id: Vec<u8>,
    /// DER SubjectPublicKeyInfo.
    pub public_key: Vec<u8>,
    /// COSE algorithm number.
    pub algorithm: i64,
    pub sign_count: u32,
    pub backup_eligible: bool,
    pub backed_up: bool,
    pub transports: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PasskeyRow {
    pub id: i64,
    pub user_id: i64,
    pub key: NewPasskey,
    pub created_at: i64,
    pub last_used_at: Option<i64>,
}

const COLUMNS: &str = "id, user_id, name, rp_id, credential_id, public_key, algorithm, sign_count,
    backup_eligible, backed_up, transports_json, created_at, last_used_at FROM passkeys";

fn read(r: &rusqlite::Row<'_>) -> rusqlite::Result<PasskeyRow> {
    let transports: String = r.get(10)?;
    Ok(PasskeyRow {
        id: r.get(0)?,
        user_id: r.get(1)?,
        key: NewPasskey {
            name: r.get(2)?,
            rp_id: r.get(3)?,
            credential_id: r.get(4)?,
            public_key: r.get(5)?,
            algorithm: r.get(6)?,
            sign_count: r.get(7)?,
            backup_eligible: r.get(8)?,
            backed_up: r.get(9)?,
            // Only hints for the browser, so an unreadable value is no error.
            transports: serde_json::from_str(&transports).unwrap_or_default(),
        },
        created_at: r.get(11)?,
        last_used_at: r.get(12)?,
    })
}

impl Store {
    pub fn add_passkey(&self, user_id: i64, new: &NewPasskey, now: i64) -> Result<i64> {
        let conn = self.conn();
        let added = conn.execute(
            "INSERT INTO passkeys (user_id, name, rp_id, credential_id, public_key, algorithm,
                 sign_count, backup_eligible, backed_up, transports_json, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
             ON CONFLICT(credential_id) DO NOTHING",
            (
                user_id,
                &new.name,
                &new.rp_id,
                &new.credential_id,
                &new.public_key,
                new.algorithm,
                new.sign_count,
                new.backup_eligible,
                new.backed_up,
                serde_json::to_string(&new.transports)?,
                now,
            ),
        )?;
        if added == 0 {
            return Err(StoreError::AlreadyExists("this passkey".into()));
        }
        Ok(conn.last_insert_rowid())
    }

    pub fn passkeys(&self, user_id: i64) -> Result<Vec<PasskeyRow>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(&format!(
            "SELECT {COLUMNS} WHERE user_id = ?1 ORDER BY created_at, id"
        ))?;
        let rows = stmt.query_map([user_id], read)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn passkey(&self, user_id: i64, credential_id: &[u8]) -> Result<Option<PasskeyRow>> {
        Ok(self
            .conn()
            .query_row(
                &format!("SELECT {COLUMNS} WHERE user_id = ?1 AND credential_id = ?2"),
                (user_id, credential_id),
                read,
            )
            .optional()?)
    }

    /// True if any passkey works at this host name.
    pub fn has_passkey_for(&self, rp_id: &str) -> Result<bool> {
        Ok(self.conn().query_row(
            "SELECT EXISTS (SELECT 1 FROM passkeys WHERE rp_id = ?1)",
            [rp_id],
            |r| r.get(0),
        )?)
    }

    /// Records a use. Returns false if the counter changed since `seen` was
    /// read (a concurrent use of the same answer).
    pub fn mark_passkey_used(
        &self,
        seen: &PasskeyRow,
        sign_count: u32,
        backed_up: bool,
        now: i64,
    ) -> Result<bool> {
        Ok(self.conn().execute(
            "UPDATE passkeys SET sign_count = ?3, backed_up = ?4, last_used_at = ?5
             WHERE id = ?1 AND sign_count = ?2",
            (seen.id, seen.key.sign_count, sign_count, backed_up, now),
        )? == 1)
    }

    /// Removes a passkey and returns its name.
    pub fn delete_passkey(&self, user_id: i64, id: i64) -> Result<String> {
        self.conn()
            .query_row(
                "DELETE FROM passkeys WHERE id = ?1 AND user_id = ?2 RETURNING name",
                (id, user_id),
                |r| r.get(0),
            )
            .optional()?
            .ok_or_else(|| StoreError::NotFound("passkey".into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(id: &[u8]) -> NewPasskey {
        NewPasskey {
            name: "Laptop".into(),
            rp_id: "localhost".into(),
            credential_id: id.to_vec(),
            public_key: vec![1, 2, 3],
            algorithm: -7,
            sign_count: 4,
            backup_eligible: true,
            backed_up: false,
            transports: vec!["internal".into()],
        }
    }

    #[test]
    fn passkeys_belong_to_one_user_and_count_up() {
        let s = Store::open_in_memory().unwrap();
        s.create_bootstrap_token("bt", 100).unwrap();
        let user = s.create_first_user("bt", "o", "h", b"s", &[], 1).unwrap();
        let id = s.add_passkey(user, &key(b"a"), 10).unwrap();
        assert!(matches!(
            s.add_passkey(user, &key(b"a"), 11),
            Err(StoreError::AlreadyExists(_))
        ));
        s.add_passkey(user, &key(b"b"), 12).unwrap();
        assert_eq!(s.passkeys(user).unwrap().len(), 2);
        assert!(s.passkey(user + 1, b"a").unwrap().is_none());
        assert!(s.has_passkey_for("localhost").unwrap());
        assert!(!s.has_passkey_for("panel.example.com").unwrap());

        let seen = s.passkey(user, b"a").unwrap().unwrap();
        assert_eq!((seen.id, &seen.key), (id, &key(b"a")));
        assert!(s.mark_passkey_used(&seen, 5, true, 20).unwrap());
        assert!(!s.mark_passkey_used(&seen, 5, true, 20).unwrap(), "a race");
        let now = s.passkey(user, b"a").unwrap().unwrap();
        assert_eq!((now.key.sign_count, now.last_used_at), (5, Some(20)));

        assert!(s.delete_passkey(user + 1, id).is_err());
        assert_eq!(s.delete_passkey(user, id).unwrap(), "Laptop");
        assert_eq!(s.passkeys(user).unwrap().len(), 1);
    }
}
