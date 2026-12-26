# ADR-0021: Passkeys, managing the account, and recovery

- Status: proposed
- Date: 2026-12-26
- Decision maker: Kevin

## Context

Signing in takes a password and an authenticator code or a recovery code
(ADR-0009). That left three gaps:

- A code can be typed into a fake sign-in page that passes it on.
- Nothing could change after setup: not the authenticator when the owner
  gets a new phone, not the password, not the recovery codes.
- An owner who lost everything was locked out for good. `keel recover` was
  only announced.

The panel listens on loopback and is opened at `http://localhost:8470`
through an SSH tunnel, or on a host name behind an access proxy. Browsers
offer passkeys (WebAuthn) in both cases, but never for an IP address, so not
at `http://127.0.0.1:8470`.

## Options

1. **What a passkey replaces.** (a) The password and the code, or (b) only
   the code.
2. **Who checks the answers.** (a) `webauthn-rs`, (b) a smaller crate, or
   (c) a module of our own on top of a crypto library.
3. **How to recover.** (a) `keel recover` sets a new password itself, or
   (b) it prints a one-time token and the panel does the rest.

## Recommendation

- **A passkey stands in for the code only (1b).** The password is always
  needed, and the authenticator cannot be turned off. A passkey is therefore
  never the only way in, and losing one never locks anybody out.
- **Our own module (2c), `kh-secrets::passkey`.** `webauthn-rs` is
  MPL-2.0, which `deny.toml` does not allow before ADR-0002 is decided, and
  brings attestation, CBOR and X.509 code the panel does not need. Without
  attestation the check is short: compare the type, challenge, origin, host
  name hash and flags, then verify one signature. `aws-lc-rs`, already in the
  build through rustls, does the cryptography. The module is tested with the
  vectors in the W3C recommendation. Its rules:
  - ES256, EdDSA and RS256 (Windows Hello). No attestation; the key comes
    from the browser's `getPublicKey()`.
  - The device must check the user (fingerprint, face or PIN) every time.
  - A passkey is stored with the host name it was made for and refused
    anywhere else; answers made inside a frame are refused.
  - Challenges are random, live in memory for five minutes, work once, and
    only for the purpose and session they were made for.
  - A signature counter that does not move forward refuses the answer.
- **Signing in gives nothing away.** The request for a sign-in challenge
  takes no username, and its answer is the same whether or not an account or
  a passkey exists. Password and passkey are sent together and fail with one
  message, so a guessed password cannot be confirmed without the second
  factor. This needs passkeys the device can find by itself (discoverable
  credentials). `GET /api/setup` does say whether any passkey is tied to the
  current host name, so the sign-in page can offer it.
- **Changes in Settings** need a second factor from the last five minutes:
  adding or removing a passkey, replacing the authenticator (the old one
  works until a code from the new one arrives), new recovery codes, a new
  password (also the current one). A new password or authenticator ends every
  other session. Sessions are listed by browser name and can be ended without
  step-up, because that only takes access away.
- **`keel recover` prints a token (3b)**, valid for 30 minutes, like
  `keel bootstrap-token`. Only the panel holds the master key that seals a
  new authenticator. Running it ends every session at once. Finishing on the
  `/recover` page replaces the password, authenticator and recovery codes and
  removes every passkey and login lock in one transaction. Whoever can run it
  as the `keelhost` user can already read the database, so it gives an
  attacker nothing new.
- **The owner is told.** Every change, a sign-in with a recovery code and a
  finished recovery go to the audit log and, if set, to the alert webhook.

Signing the exact High-risk operation with a passkey, checked by the root
helper (ADR-0001, ADR-0007), is not part of this. Until then High-risk
actions need the same step-up as Medium-risk ones.

## Decision

(Filled in when the status becomes `accepted`.)

## Consequences

- A passkey made at `localhost` does not work on the panel's host name, or
  the other way round. Settings shows the host name of each.
- All panels opened at `localhost` share that name. The account id inside a
  passkey is random, so two panels never overwrite each other's.
- Old security keys that cannot store passkeys (U2F only) do not work.
- `sessions`, `users` and `bootstrap_tokens` get new columns; existing
  sessions keep working after an update.
- Sign-in events in the audit log now start with `auth.`, which is what the
  "Sign-ins and accounts" filter looks for. Events from before keep their old
  names.
