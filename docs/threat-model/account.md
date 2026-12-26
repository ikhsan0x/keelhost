# Threat model: signing in and the owner's account

Code: `kh-api` (`auth`, `setup`, `passkeys`, `challenges`, `account`,
`session`), `kh-secrets` (`password`, `totp`, `passkey`, `token`),
`keel recover`. Decisions: ADR-0009, ADR-0021.

The panel listens on loopback. Whoever reaches this code has an SSH tunnel to
the server, runs something on it, or has passed an access proxy in front of it.

| Threat | Control | Status |
| --- | --- | --- |
| Guessing the password | Argon2id; a second factor is always needed; the account locks for 1 minute after 5 failures, doubling to 1 hour | Done + tests |
| Finding out whether the password alone is right, or which accounts exist | Password and second factor are sent together and fail with one message; unknown accounts cost the same time; the request for a passkey challenge takes no username | Done + tests |
| A fake sign-in page passes the code on | Not prevented for codes. A passkey is tied to the host name: the browser offers it nowhere else, and the panel checks the signed origin and host name | Done + tests; codes are a residual risk |
| A captured passkey answer is used again, or for something else | Random challenge, spent on first use whatever the outcome, five minutes, tied to sign-in, step-up or registration and to the session | Done + tests |
| A stolen device signs in with its passkey | The password is needed too; the device must check the user each time | Done + tests |
| A copied passkey | A counter that does not go forward is refused and audited. Synced passkeys do not count, so a copy in someone's cloud account is not noticed | Partly; Settings shows "synced" |
| A stolen session changes how the owner signs in | Every such change needs a second factor from the last five minutes; the password change also needs the current password, with a lock after 5 failures; other sessions end | Done + tests |
| Within five minutes of a sign-in or step-up, a stolen session can still change them | The owner is told through the alert webhook and the audit log, and can undo everything with `keel recover` | Residual risk |
| Flooding sign-in challenges fills memory or keeps the owner out | At most 512, the oldest makes room; challenges of signed-in sessions are kept apart; codes need no challenge | Done + tests |
| The owner loses every factor | `keel recover` over SSH: a random one-time token for 30 minutes | Done + tests; not tried on a real server |
| `keel recover` as a way in | Needs the `keelhost` user or root on the server, who can already change the database. The token is stored as a hash; it is not accepted by first setup, nor a setup token by recovery | Done + tests |
| Locking the recovery page by wrong tokens | Recovery tokens are not throttled: 256 random bits cannot be guessed | By design |
| Reading sessions or seeds from a copy of the database | Session tokens, recovery codes and one-time tokens are stored as hashes, authenticator secrets are sealed with the master key, passkeys are public keys | Done + tests |
| Cross-site requests | `SameSite=Strict` cookie, `Origin` must match `Host` on every change, `frame-ancestors 'none'`; passkey answers made in a frame are refused | Done + tests |
| A compromised panel process | Not prevented here: it can create sessions and change the account. The root helper is the second control ([helper.md](helper.md)); it does not check a passkey yet | Residual risk (ADR-0001) |
