//! Accounts, sessions, login throttling and bootstrap tokens. Tokens are
//! stored only as hashes (see `kh-secrets::token`); the timing policy
//! (idle timeout, lockout steps) lives in `kh-api`.

use rusqlite::OptionalExtension;

use crate::{Result, Store, StoreError};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserRow {
    pub id: i64,
    pub username: String,
    pub password_hash: String,
    pub totp_sealed: Vec<u8>,
    pub totp_last_step: i64,
    /// The random user handle passkeys are stored under.
    pub webauthn_id: Vec<u8>,
    pub password_changed_at: i64,
    pub totp_changed_at: i64,
}

/// The second factor a session was started with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Factor {
    Authenticator,
    RecoveryCode,
    Passkey,
}

impl Factor {
    pub fn as_str(self) -> &'static str {
        match self {
            Factor::Authenticator => "authenticator",
            Factor::RecoveryCode => "recovery_code",
            Factor::Passkey => "passkey",
        }
    }

    pub(crate) fn parse(s: &str) -> Self {
        match s {
            "recovery_code" => Factor::RecoveryCode,
            "passkey" => Factor::Passkey,
            _ => Factor::Authenticator,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct NewSession<'a> {
    pub token_hash: &'a str,
    pub user_id: i64,
    pub signed_in_with: Factor,
    /// What the browser calls itself, to recognise the session later.
    pub browser: &'a str,
    pub expires_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionRow {
    /// Names the session in the API; says nothing about its token.
    pub public_id: String,
    pub user_id: i64,
    pub username: String,
    pub created_at: i64,
    pub last_seen: i64,
    pub expires_at: i64,
    pub step_up_at: Option<i64>,
    pub signed_in_with: Factor,
    pub browser: String,
}

pub(crate) const SESSION_COLUMNS: &str = "s.public_id, s.user_id, u.username, s.created_at, \
     s.last_seen, s.expires_at, s.step_up_at, s.signed_in_with, s.browser \
     FROM sessions s JOIN users u ON u.id = s.user_id";

impl SessionRow {
    pub(crate) fn read(r: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        Ok(SessionRow {
            public_id: r.get(0)?,
            user_id: r.get(1)?,
            username: r.get(2)?,
            created_at: r.get(3)?,
            last_seen: r.get(4)?,
            expires_at: r.get(5)?,
            step_up_at: r.get(6)?,
            signed_in_with: Factor::parse(&r.get::<_, String>(7)?),
            browser: r.get(8)?,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Throttle {
    pub failures: i64,
    pub locked_until: i64,
}

/// A one-time token that exists, is unused and has not expired.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BootstrapRow {
    pub pending_totp: Option<Vec<u8>>,
}

impl Store {
    pub fn user_count(&self) -> Result<i64> {
        Ok(self
            .conn()
            .query_row("SELECT count(*) FROM users", [], |r| r.get(0))?)
    }

    /// Creates the first account and its recovery codes, and consumes the
    /// bootstrap token, in one transaction. Fails if any account exists.
    pub fn create_first_user(
        &self,
        bootstrap_hash: &str,
        username: &str,
        password_hash: &str,
        totp_sealed: &[u8],
        recovery_hashes: &[String],
        now: i64,
    ) -> Result<i64> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let users: i64 = tx.query_row("SELECT count(*) FROM users", [], |r| r.get(0))?;
        if users > 0 {
            return Err(StoreError::AlreadyExists("an account".into()));
        }
        let consumed = tx.execute(
            "UPDATE bootstrap_tokens SET used_at = ?2, pending_totp = NULL
             WHERE token_hash = ?1 AND purpose = 'setup'
                 AND used_at IS NULL AND expires_at > ?2",
            (bootstrap_hash, now),
        )?;
        if consumed != 1 {
            return Err(StoreError::NotFound("bootstrap token".into()));
        }
        tx.execute(
            "INSERT INTO users (username, password_hash, totp_sealed, created_at, webauthn_id)
             VALUES (?1, ?2, ?3, ?4, randomblob(32))",
            (username, password_hash, totp_sealed, now),
        )?;
        let id = tx.last_insert_rowid();
        for h in recovery_hashes {
            tx.execute(
                "INSERT INTO recovery_codes (user_id, code_hash) VALUES (?1, ?2)",
                (id, h),
            )?;
        }
        tx.commit()?;
        Ok(id)
    }

    pub fn user_by_name(&self, username: &str) -> Result<Option<UserRow>> {
        self.user_where("username = ?1", username)
    }

    pub fn user_by_id(&self, id: i64) -> Result<Option<UserRow>> {
        self.user_where("id = ?1", id)
    }

    fn user_where(&self, clause: &str, arg: impl rusqlite::ToSql) -> Result<Option<UserRow>> {
        let sql = format!(
            "SELECT id, username, password_hash, totp_sealed, totp_last_step, webauthn_id,
                    COALESCE(password_changed_at, created_at),
                    COALESCE(totp_changed_at, created_at)
             FROM users WHERE {clause}"
        );
        Ok(self
            .conn()
            .query_row(&sql, [arg], |r| {
                Ok(UserRow {
                    id: r.get(0)?,
                    username: r.get(1)?,
                    password_hash: r.get(2)?,
                    totp_sealed: r.get(3)?,
                    totp_last_step: r.get(4)?,
                    webauthn_id: r.get(5)?,
                    password_changed_at: r.get(6)?,
                    totp_changed_at: r.get(7)?,
                })
            })
            .optional()?)
    }

    /// Records a used TOTP step. Returns false if an equal or newer step was
    /// already recorded (a concurrent replay).
    pub fn mark_totp_step(&self, user_id: i64, step: i64) -> Result<bool> {
        Ok(self.conn().execute(
            "UPDATE users SET totp_last_step = ?2 WHERE id = ?1 AND totp_last_step < ?2",
            (user_id, step),
        )? == 1)
    }

    /// Marks a recovery code used. Returns false if unknown or already used.
    pub fn use_recovery_code(&self, user_id: i64, code_hash: &str, now: i64) -> Result<bool> {
        Ok(self.conn().execute(
            "UPDATE recovery_codes SET used_at = ?3
             WHERE user_id = ?1 AND code_hash = ?2 AND used_at IS NULL",
            (user_id, code_hash, now),
        )? == 1)
    }

    pub fn recovery_codes_left(&self, user_id: i64) -> Result<i64> {
        Ok(self.conn().query_row(
            "SELECT count(*) FROM recovery_codes WHERE user_id = ?1 AND used_at IS NULL",
            [user_id],
            |r| r.get(0),
        )?)
    }

    pub fn create_session(&self, new: &NewSession<'_>, now: i64) -> Result<()> {
        self.conn().execute(
            "INSERT INTO sessions (token_hash, user_id, created_at, last_seen, expires_at,
                                   step_up_at, public_id, signed_in_with, browser)
             VALUES (?1, ?2, ?3, ?3, ?4, ?3, lower(hex(randomblob(8))), ?5, ?6)",
            (
                new.token_hash,
                new.user_id,
                now,
                new.expires_at,
                new.signed_in_with.as_str(),
                new.browser,
            ),
        )?;
        Ok(())
    }

    pub fn session(&self, token_hash: &str) -> Result<Option<SessionRow>> {
        let sql = format!("SELECT {SESSION_COLUMNS} WHERE s.token_hash = ?1");
        Ok(self
            .conn()
            .query_row(&sql, [token_hash], SessionRow::read)
            .optional()?)
    }

    pub fn touch_session(&self, token_hash: &str, now: i64) -> Result<()> {
        self.conn().execute(
            "UPDATE sessions SET last_seen = ?2 WHERE token_hash = ?1",
            (token_hash, now),
        )?;
        Ok(())
    }

    pub fn mark_step_up(&self, token_hash: &str, now: i64) -> Result<()> {
        self.conn().execute(
            "UPDATE sessions SET step_up_at = ?2 WHERE token_hash = ?1",
            (token_hash, now),
        )?;
        Ok(())
    }

    pub fn delete_session(&self, token_hash: &str) -> Result<()> {
        self.conn()
            .execute("DELETE FROM sessions WHERE token_hash = ?1", [token_hash])?;
        Ok(())
    }

    /// Removes expired sessions and stale one-time tokens.
    pub fn purge_expired(&self, now: i64, idle_secs: i64) -> Result<()> {
        let conn = self.conn();
        conn.execute(
            "DELETE FROM sessions WHERE expires_at <= ?1 OR last_seen <= ?1 - ?2",
            (now, idle_secs),
        )?;
        conn.execute("DELETE FROM bootstrap_tokens WHERE expires_at <= ?1", [now])?;
        Ok(())
    }

    pub fn throttle(&self, key: &str) -> Result<Throttle> {
        Ok(self
            .conn()
            .query_row(
                "SELECT failures, locked_until FROM login_throttle WHERE key = ?1",
                [key],
                |r| {
                    Ok(Throttle {
                        failures: r.get(0)?,
                        locked_until: r.get(1)?,
                    })
                },
            )
            .optional()?
            .unwrap_or(Throttle {
                failures: 0,
                locked_until: 0,
            }))
    }

    pub fn set_throttle(&self, key: &str, t: Throttle, now: i64) -> Result<()> {
        self.conn().execute(
            "INSERT INTO login_throttle (key, failures, locked_until, updated_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(key) DO UPDATE SET failures = ?2, locked_until = ?3, updated_at = ?4",
            (key, t.failures, t.locked_until, now),
        )?;
        Ok(())
    }

    pub fn clear_throttle(&self, key: &str) -> Result<()> {
        self.conn()
            .execute("DELETE FROM login_throttle WHERE key = ?1", [key])?;
        Ok(())
    }

    pub fn create_bootstrap_token(&self, token_hash: &str, expires_at: i64) -> Result<()> {
        self.conn().execute(
            "INSERT INTO bootstrap_tokens (token_hash, expires_at) VALUES (?1, ?2)",
            (token_hash, expires_at),
        )?;
        Ok(())
    }

    /// A token for first setup (`keel bootstrap-token`).
    pub fn bootstrap_token(&self, token_hash: &str, now: i64) -> Result<Option<BootstrapRow>> {
        self.one_time_token(token_hash, "setup", now)
    }

    /// A token that resets the account (`keel recover`).
    pub fn recovery_token(&self, token_hash: &str, now: i64) -> Result<Option<BootstrapRow>> {
        self.one_time_token(token_hash, "recover", now)
    }

    fn one_time_token(
        &self,
        token_hash: &str,
        purpose: &str,
        now: i64,
    ) -> Result<Option<BootstrapRow>> {
        Ok(self
            .conn()
            .query_row(
                "SELECT pending_totp FROM bootstrap_tokens
                 WHERE token_hash = ?1 AND purpose = ?2 AND used_at IS NULL AND expires_at > ?3",
                (token_hash, purpose, now),
                |r| {
                    Ok(BootstrapRow {
                        pending_totp: r.get(0)?,
                    })
                },
            )
            .optional()?)
    }

    pub fn set_pending_totp(&self, token_hash: &str, sealed: &[u8]) -> Result<()> {
        self.conn().execute(
            "UPDATE bootstrap_tokens SET pending_totp = ?2 WHERE token_hash = ?1 AND used_at IS NULL",
            (token_hash, sealed),
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup(s: &Store) -> i64 {
        s.create_bootstrap_token("bt", 100).unwrap();
        s.create_first_user(
            "bt",
            "owner",
            "$argon2id$x",
            b"sealed",
            &["r1".into(), "r2".into()],
            10,
        )
        .unwrap()
    }

    #[test]
    fn first_user_consumes_the_bootstrap_token_once() {
        let s = Store::open_in_memory().unwrap();
        let id = setup(&s);
        assert_eq!(s.user_count().unwrap(), 1);
        assert_eq!(s.user_by_name("owner").unwrap().unwrap().id, id);
        assert!(s.bootstrap_token("bt", 11).unwrap().is_none());
        // A second account cannot be created, even with a fresh token.
        s.create_bootstrap_token("bt2", 100).unwrap();
        assert!(
            s.create_first_user("bt2", "eve", "h", b"s", &[], 12)
                .is_err()
        );
    }

    #[test]
    fn expired_bootstrap_token_is_refused() {
        let s = Store::open_in_memory().unwrap();
        s.create_bootstrap_token("bt", 100).unwrap();
        assert!(s.bootstrap_token("bt", 100).unwrap().is_none());
        assert!(
            s.create_first_user("bt", "owner", "h", b"s", &[], 100)
                .is_err()
        );
        assert_eq!(s.user_count().unwrap(), 0);
    }

    #[test]
    fn totp_steps_and_recovery_codes_are_single_use() {
        let s = Store::open_in_memory().unwrap();
        let id = setup(&s);
        assert!(s.mark_totp_step(id, 5).unwrap());
        assert!(!s.mark_totp_step(id, 5).unwrap());
        assert!(!s.mark_totp_step(id, 4).unwrap());
        assert!(s.use_recovery_code(id, "r1", 20).unwrap());
        assert!(!s.use_recovery_code(id, "r1", 21).unwrap());
        assert!(!s.use_recovery_code(id, "nope", 21).unwrap());
        assert_eq!(s.recovery_codes_left(id).unwrap(), 1);
    }

    #[test]
    fn sessions_and_throttle() {
        let s = Store::open_in_memory().unwrap();
        let id = setup(&s);
        let new = NewSession {
            token_hash: "h1",
            user_id: id,
            signed_in_with: Factor::Passkey,
            browser: "Firefox",
            expires_at: 1000,
        };
        s.create_session(&new, 50).unwrap();
        let row = s.session("h1").unwrap().unwrap();
        assert_eq!((row.username.as_str(), row.step_up_at), ("owner", Some(50)));
        assert_eq!(row.signed_in_with, Factor::Passkey);
        assert_eq!(row.public_id.len(), 16);
        s.touch_session("h1", 60).unwrap();
        s.purge_expired(60 + 1800, 1800).unwrap();
        assert!(s.session("h1").unwrap().is_none());

        let t = Throttle {
            failures: 3,
            locked_until: 99,
        };
        s.set_throttle("user:owner", t, 1).unwrap();
        assert_eq!(s.throttle("user:owner").unwrap(), t);
        s.clear_throttle("user:owner").unwrap();
        assert_eq!(s.throttle("user:owner").unwrap().failures, 0);
    }
}
