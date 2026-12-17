# ADR-0009: Secrets, credentials and sessions

- Status: proposed
- Date: 2026-12-17
- Deciders: Kevin

## Context

Phase 1 adds the first things worth stealing: the admin password, a TOTP
seed, session tokens, a Cloudflare API token and per-app environment
secrets. The blueprint requires that secrets are encrypted at rest, never
logged, never shown back in the UI and never sent to an LLM.

## Decision

- **Master key.** One 32-byte key, delivered by systemd
  `LoadCredentialEncrypted=` as `$CREDENTIALS_DIRECTORY/keelhost-master-key`
  (hex). The installer creates it with `systemd-creds encrypt`, bound to the
  host. The key never lives in the state directory, so a copy of
  `state.db` alone reveals nothing.
- **Sealing** (`kh-secrets::MasterKey::seal`). XChaCha20-Poly1305 with a
  random 24-byte nonce. Layout: `version (1) | key id (8) | nonce (24) |
  ciphertext`. The associated data is `scope \0 name`, so a sealed value
  copied to another row (another app, another variable) fails to open. The
  key id is the first 8 bytes of SHA-256 of the key and turns a wrong key
  into a clear error instead of a generic decryption failure.
- **Passwords.** Argon2id with the crate's default parameters (19 MiB,
  t=2, p=1), PHC string format. Length 12 to 256 characters. Unknown
  usernames are checked against a dummy hash so timing does not reveal
  which accounts exist.
- **TOTP.** RFC 6238, SHA-1, 6 digits, 30 s step, one step of skew either
  way. The last accepted step is stored per user and a code for that step
  or an earlier one is refused, so a code cannot be replayed. The seed is
  sealed with the master key.
- **Recovery codes.** Ten single-use codes (`xxxx-xxxx-xxxx-xxxx`), stored
  as SHA-256 hashes. They are high-entropy, so a slow hash is not needed.
- **Tokens.** Session and bootstrap tokens are 32 random bytes, base64url.
  Only their SHA-256 hash is stored; the cookie holds the token.
- **Sessions.** Cookie `__Host-kh_session`, `Secure; HttpOnly;
  SameSite=Strict; Path=/`. Idle timeout 30 minutes, absolute lifetime 12
  hours, a new token on every login. Step-up (TOTP again) is valid for 5
  minutes and is required for Medium-risk actions; High-risk actions will
  need a passkey from phase 4 and use TOTP step-up until then.
- **Brute force.** After 5 failures for a username, logins for it are
  locked for 1 minute, doubling up to 1 hour. The lock is keyed by
  username, not IP, because the panel normally sits behind one reverse
  proxy.
- **First user.** There is no default password. `keel bootstrap-token`
  (run as root on the host) prints a one-time token valid for 30 minutes.
  The setup page exchanges it, together with a password and a confirmed
  TOTP code, for the only admin account. The token is consumed in the same
  transaction that creates the user.
- **Audit log.** Every security-relevant action is appended to a hash
  chain (`kh-store::audit`), so edits or deletions in the table are
  detected by `verify_audit_chain`.

## Consequences

- Losing the host's credential store (reinstalling the OS without a
  backup of the encrypted credential) makes every sealed secret
  unreadable. Backups must include the encrypted credential file.
- `kh-store` stores only sealed bytes and hashes; it never depends on
  `kh-secrets`, and plaintext only exists in `kh-api` while a request is
  handled.
- Rotating the master key is not in the MVP. The key id in each sealed
  value makes a later re-encryption pass possible.
