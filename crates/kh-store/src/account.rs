//! Changing the account after setup: password, authenticator, recovery
//! codes, sessions, and the reset started by `keel recover`. Every change
//! that replaces a way to sign in also ends the other sessions, in the same
//! transaction.

use rusqlite::{OptionalExtension, Transaction};

use crate::auth::{SESSION_COLUMNS, SessionRow};
use crate::{Result, Store, StoreError};

/// What `keel recover` puts in place of the old ways to sign in.
#[derive(Debug, Clone, Copy)]
pub struct AccountReset<'a> {
    pub token_hash: &'a str,
    pub password_hash: &'a str,
    pub totp_sealed: &'a [u8],
    /// The step of the code that confirmed the new authenticator.
    pub totp_step: i64,
    pub recovery_hashes: &'a [String],
}

fn insert_recovery_codes(tx: &Transaction<'_>, user_id: i64, hashes: &[String]) -> Result<()> {
    tx.execute("DELETE FROM recovery_codes WHERE user_id = ?1", [user_id])?;
    for hash in hashes {
        tx.execute(
            "INSERT INTO recovery_codes (user_id, code_hash) VALUES (?1, ?2)",
            (user_id, hash),
        )?;
    }
    Ok(())
}

fn end_other_sessions(tx: &Transaction<'_>, user_id: i64, keep: &str) -> Result<()> {
    tx.execute(
        "DELETE FROM sessions WHERE user_id = ?1 AND token_hash <> ?2",
        (user_id, keep),
    )?;
    Ok(())
}

impl Store {
    /// The owner: the only account until there are more.
    pub fn owner(&self) -> Result<Option<(i64, String)>> {
        Ok(self
            .conn()
            .query_row(
                "SELECT id, username FROM users ORDER BY id LIMIT 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?)
    }

    pub fn change_password(
        &self,
        user_id: i64,
        password_hash: &str,
        keep_session: &str,
        now: i64,
    ) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        tx.execute(
            "UPDATE users SET password_hash = ?2, password_changed_at = ?3 WHERE id = ?1",
            (user_id, password_hash, now),
        )?;
        end_other_sessions(&tx, user_id, keep_session)?;
        Ok(tx.commit()?)
    }

    /// Replaces the recovery codes; the old ones stop working.
    pub fn replace_recovery_codes(&self, user_id: i64, hashes: &[String]) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        insert_recovery_codes(&tx, user_id, hashes)?;
        Ok(tx.commit()?)
    }

    /// Keeps a new authenticator secret until a code confirms it.
    pub fn start_totp_enrollment(
        &self,
        user_id: i64,
        session: &str,
        sealed: &[u8],
        expires_at: i64,
    ) -> Result<()> {
        self.conn().execute(
            "INSERT INTO totp_enrollments (user_id, session, sealed, expires_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(user_id) DO UPDATE SET session = ?2, sealed = ?3, expires_at = ?4",
            (user_id, session, sealed, expires_at),
        )?;
        Ok(())
    }

    pub fn totp_enrollment(
        &self,
        user_id: i64,
        session: &str,
        now: i64,
    ) -> Result<Option<Vec<u8>>> {
        Ok(self
            .conn()
            .query_row(
                "SELECT sealed FROM totp_enrollments
                 WHERE user_id = ?1 AND session = ?2 AND expires_at > ?3",
                (user_id, session, now),
                |r| r.get(0),
            )
            .optional()?)
    }

    /// Switches to a new authenticator; codes from the old one stop working.
    pub fn replace_totp(
        &self,
        user_id: i64,
        sealed: &[u8],
        step: i64,
        keep_session: &str,
        now: i64,
    ) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        tx.execute(
            "UPDATE users SET totp_sealed = ?2, totp_last_step = ?3, totp_changed_at = ?4
             WHERE id = ?1",
            (user_id, sealed, step, now),
        )?;
        tx.execute("DELETE FROM totp_enrollments WHERE user_id = ?1", [user_id])?;
        end_other_sessions(&tx, user_id, keep_session)?;
        Ok(tx.commit()?)
    }

    pub fn sessions(&self, user_id: i64) -> Result<Vec<SessionRow>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(&format!(
            "SELECT {SESSION_COLUMNS} WHERE s.user_id = ?1 ORDER BY s.last_seen DESC, s.rowid DESC"
        ))?;
        let rows = stmt.query_map([user_id], SessionRow::read)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn end_session(&self, user_id: i64, public_id: &str) -> Result<()> {
        let ended = self.conn().execute(
            "DELETE FROM sessions WHERE user_id = ?1 AND public_id = ?2",
            (user_id, public_id),
        )?;
        if ended == 0 {
            return Err(StoreError::NotFound("session".into()));
        }
        Ok(())
    }

    /// Ends every session but `keep` and returns how many.
    pub fn end_other_sessions(&self, user_id: i64, keep: &str) -> Result<usize> {
        Ok(self.conn().execute(
            "DELETE FROM sessions WHERE user_id = ?1 AND token_hash <> ?2",
            (user_id, keep),
        )?)
    }

    /// Stores a `keel recover` token in place of any earlier one, and ends
    /// every session and API token: whoever needs a reset may not be the
    /// only one with access. The old password and codes work until the reset
    /// is finished.
    pub fn create_recovery_token(&self, token_hash: &str, expires_at: i64) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        tx.execute("DELETE FROM bootstrap_tokens WHERE purpose = 'recover'", [])?;
        tx.execute("DELETE FROM sessions", [])?;
        tx.execute("DELETE FROM api_tokens", [])?;
        tx.execute(
            "INSERT INTO bootstrap_tokens (token_hash, expires_at, purpose)
             VALUES (?1, ?2, 'recover')",
            (token_hash, expires_at),
        )?;
        Ok(tx.commit()?)
    }

    /// Finishes a reset: consumes the token, replaces the password, the
    /// authenticator and the recovery codes, and removes every passkey,
    /// session, API token and login lock.
    pub fn reset_account(&self, user_id: i64, new: &AccountReset<'_>, now: i64) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let consumed = tx.execute(
            "UPDATE bootstrap_tokens SET used_at = ?2, pending_totp = NULL
             WHERE token_hash = ?1 AND purpose = 'recover'
                 AND used_at IS NULL AND expires_at > ?2",
            (new.token_hash, now),
        )?;
        if consumed != 1 {
            return Err(StoreError::NotFound("recovery token".into()));
        }
        tx.execute(
            "UPDATE users SET password_hash = ?2, password_changed_at = ?5,
                 totp_sealed = ?3, totp_last_step = ?4, totp_changed_at = ?5
             WHERE id = ?1",
            (
                user_id,
                new.password_hash,
                new.totp_sealed,
                new.totp_step,
                now,
            ),
        )?;
        insert_recovery_codes(&tx, user_id, new.recovery_hashes)?;
        tx.execute("DELETE FROM passkeys WHERE user_id = ?1", [user_id])?;
        tx.execute("DELETE FROM sessions WHERE user_id = ?1", [user_id])?;
        tx.execute("DELETE FROM api_tokens WHERE user_id = ?1", [user_id])?;
        tx.execute("DELETE FROM login_throttle", [])?;
        Ok(tx.commit()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api_tokens::NewApiToken;
    use crate::auth::{Factor, NewSession, Throttle};
    use crate::passkeys::NewPasskey;

    fn store() -> (Store, i64) {
        let s = Store::open_in_memory().unwrap();
        s.create_bootstrap_token("bt", 100).unwrap();
        let id = s
            .create_first_user("bt", "owner", "old", b"old", &["r1".into()], 10)
            .unwrap();
        (s, id)
    }

    fn sign_in(s: &Store, user_id: i64, token_hash: &str) {
        let new = NewSession {
            token_hash,
            user_id,
            signed_in_with: Factor::Authenticator,
            browser: "",
            expires_at: 10_000,
        };
        s.create_session(&new, 20).unwrap();
    }

    fn reset<'a>(token_hash: &'a str, codes: &'a [String]) -> AccountReset<'a> {
        AccountReset {
            token_hash,
            password_hash: "new",
            totp_sealed: b"new",
            totp_step: 7,
            recovery_hashes: codes,
        }
    }

    #[test]
    fn replacing_a_credential_ends_the_other_sessions() {
        let (s, id) = store();
        for token in ["a", "b", "c"] {
            sign_in(&s, id, token);
        }
        s.change_password(id, "new", "a", 30).unwrap();
        assert_eq!(s.sessions(id).unwrap().len(), 1);
        assert!(s.session("a").unwrap().is_some());
        let user = s.user_by_id(id).unwrap().unwrap();
        assert_eq!(user.password_hash, "new");
        assert_eq!((user.password_changed_at, user.totp_changed_at), (30, 10));

        sign_in(&s, id, "b");
        s.start_totp_enrollment(id, "a", b"new", 50).unwrap();
        assert!(s.totp_enrollment(id, "b", 40).unwrap().is_none());
        assert!(s.totp_enrollment(id, "a", 50).unwrap().is_none(), "expired");
        assert_eq!(s.totp_enrollment(id, "a", 40).unwrap().unwrap(), b"new");
        s.replace_totp(id, b"new", 7, "a", 40).unwrap();
        assert!(s.session("b").unwrap().is_none());
        assert!(s.totp_enrollment(id, "a", 40).unwrap().is_none());
        let user = s.user_by_id(id).unwrap().unwrap();
        assert_eq!(
            (user.totp_sealed.as_slice(), user.totp_last_step),
            (&b"new"[..], 7)
        );
    }

    #[test]
    fn an_enrollment_ends_with_its_session() {
        let (s, id) = store();
        sign_in(&s, id, "a");
        s.start_totp_enrollment(id, "a", b"new", 50).unwrap();
        s.delete_session("a").unwrap();
        assert!(s.totp_enrollment(id, "a", 40).unwrap().is_none());
    }

    #[test]
    fn sessions_end_by_their_public_id() {
        let (s, id) = store();
        sign_in(&s, id, "a");
        sign_in(&s, id, "b");
        let b = s.session("b").unwrap().unwrap().public_id;
        assert!(s.end_session(id + 1, &b).is_err(), "someone else's");
        s.end_session(id, &b).unwrap();
        assert!(s.end_session(id, &b).is_err());
        sign_in(&s, id, "c");
        assert_eq!(s.end_other_sessions(id, "a").unwrap(), 1);
        assert_eq!(s.sessions(id).unwrap().len(), 1);
    }

    #[test]
    fn a_reset_replaces_every_way_in_once() {
        let (s, id) = store();
        assert_eq!(s.owner().unwrap(), Some((id, "owner".into())));
        sign_in(&s, id, "a");
        let key = NewPasskey {
            name: "k".into(),
            rp_id: "localhost".into(),
            credential_id: vec![1],
            public_key: vec![1],
            algorithm: -7,
            sign_count: 0,
            backup_eligible: false,
            backed_up: false,
            transports: vec![],
        };
        s.add_passkey(id, &key, 20).unwrap();
        let locked = Throttle {
            failures: 9,
            locked_until: 999,
        };
        s.set_throttle("user:owner", locked, 20).unwrap();
        let script = |name: &'static str| NewApiToken {
            token_hash: name,
            user_id: id,
            name,
            rights: &["read"],
            apps: None,
            expires_at: 10_000,
        };
        s.create_api_token(&script("before"), 20).unwrap();

        s.create_recovery_token("t0", 100).unwrap();
        s.create_recovery_token("t1", 100).unwrap();
        assert!(s.session("a").unwrap().is_none(), "signed out at once");
        assert!(s.api_token("before").unwrap().is_none(), "ended at once");
        // Whoever still knows the old password can make one meanwhile.
        s.create_api_token(&script("during"), 20).unwrap();
        assert!(s.recovery_token("t0", 30).unwrap().is_none(), "replaced");
        assert!(s.bootstrap_token("t1", 30).unwrap().is_none(), "other use");
        assert!(
            s.create_first_user("t1", "eve", "h", b"s", &[], 30)
                .is_err()
        );

        let codes = ["n1".to_owned(), "n2".to_owned()];
        assert!(s.reset_account(id, &reset("t1", &codes), 100).is_err());
        assert_eq!(s.user_by_id(id).unwrap().unwrap().password_hash, "old");
        s.reset_account(id, &reset("t1", &codes), 40).unwrap();
        let user = s.user_by_id(id).unwrap().unwrap();
        assert_eq!(user.password_hash, "new");
        assert_eq!(user.totp_sealed, b"new");
        assert_eq!(s.recovery_codes_left(id).unwrap(), 2);
        assert!(!s.use_recovery_code(id, "r1", 41).unwrap());
        assert!(s.passkeys(id).unwrap().is_empty());
        assert!(s.api_token("during").unwrap().is_none());
        assert_eq!(s.throttle("user:owner").unwrap().failures, 0);
        assert!(
            s.reset_account(id, &reset("t1", &codes), 41).is_err(),
            "once"
        );
    }
}
