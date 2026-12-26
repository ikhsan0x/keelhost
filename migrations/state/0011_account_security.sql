-- Passkeys and managing the account from the panel (ADR-0021).

-- What a passkey stores to name the account. Random, so two panels that
-- are both opened at http://localhost never replace each other's passkey.
ALTER TABLE users ADD COLUMN webauthn_id BLOB;
UPDATE users SET webauthn_id = randomblob(32);
-- NULL until changed after setup.
ALTER TABLE users ADD COLUMN password_changed_at INTEGER;
ALTER TABLE users ADD COLUMN totp_changed_at INTEGER;

CREATE TABLE passkeys (
    id              INTEGER PRIMARY KEY,
    user_id         INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    name            TEXT NOT NULL CHECK (length(name) BETWEEN 1 AND 64),
    -- The host name the browser tied it to; it works on no other.
    rp_id           TEXT NOT NULL,
    credential_id   BLOB NOT NULL UNIQUE,
    -- DER SubjectPublicKeyInfo, and its COSE algorithm number.
    public_key      BLOB NOT NULL,
    algorithm       INTEGER NOT NULL,
    sign_count      INTEGER NOT NULL,
    backup_eligible INTEGER NOT NULL,
    backed_up       INTEGER NOT NULL,
    -- JSON array of hints for the browser, such as "usb" or "internal".
    transports_json TEXT NOT NULL,
    created_at      INTEGER NOT NULL,
    last_used_at    INTEGER
) STRICT;

CREATE INDEX passkeys_by_user ON passkeys(user_id);

-- A new authenticator secret that was shown but not confirmed with a code.
-- It ends with the session that asked for it.
CREATE TABLE totp_enrollments (
    user_id    INTEGER PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
    session    TEXT NOT NULL REFERENCES sessions(token_hash) ON DELETE CASCADE,
    sealed     BLOB NOT NULL,
    expires_at INTEGER NOT NULL
) STRICT;

-- A name for a session that is safe to show: not derived from its token.
ALTER TABLE sessions ADD COLUMN public_id TEXT NOT NULL DEFAULT '';
UPDATE sessions SET public_id = lower(hex(randomblob(8)));
CREATE UNIQUE INDEX sessions_by_public_id ON sessions(public_id);
ALTER TABLE sessions ADD COLUMN browser TEXT NOT NULL DEFAULT '';
ALTER TABLE sessions ADD COLUMN signed_in_with TEXT NOT NULL DEFAULT 'authenticator'
    CHECK (signed_in_with IN ('authenticator', 'recovery_code', 'passkey'));

-- `keel recover` makes tokens like `keel bootstrap-token` does, but for an
-- account that exists.
ALTER TABLE bootstrap_tokens ADD COLUMN purpose TEXT NOT NULL DEFAULT 'setup'
    CHECK (purpose IN ('setup', 'recover'));
