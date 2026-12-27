# Threat model: API tokens

Code: `kh-policy` (`token`), `kh-api` (`access`, `tokens`, `security`),
`kh-store` (`api_tokens`), `kh-secrets` (`token`). Decision: ADR-0034.

A token lies outside the server: in a CI system, a script, another machine.
The panel still listens on loopback, so whoever finds one also needs a way to
that port, except for deploying: that also works at the public address, once
the owner opens it ([public-api.md](public-api.md)). This table does not count
on either.

| Threat | Control | Status |
| --- | --- | --- |
| A leaked token | It has only the rights and apps chosen for it, ends within a year, and is revoked with one click; the panel shows when it was last used | Done + tests |
| A leaked token takes over the server | Account, tokens, firewall, stored credentials, server settings, deleting and restoring are closed to every token, by the list of open endpoints and again by risk level | Done + tests |
| A leaked token with `configure` | Can run any program as the apps it is for, and read their data. The panel says so before one is made | Residual risk |
| A new endpoint is open to tokens by accident | An endpoint that is not in the list refuses all; a test calls every endpoint of the OpenAPI document with every right | Done + tests |
| A token for one app learns about or touches another | The app in the path is checked before anything is read, with one answer for apps that exist and those that do not; lists are cut down; a test looks for the other app's name in every answer | Done + tests |
| A new app with the name of a deleted one | The token's link to an app is deleted with the app | Done + tests |
| A stolen session makes a token to stay | Needs a second factor from the last five minutes; the owner is told through the alert webhook and the audit log; `keel recover` ends all tokens | Done + tests |
| Within five minutes of a sign-in or step-up, a stolen session can still make one | As above, and tokens can be revoked without a second factor | Residual risk |
| A web page uses a token, or the owner's cookie next to one | A change that a browser marks as sent by a page must come from the panel itself; there are no CORS headers, so no other page can send a token or read an answer; a request with a token never looks at the cookie | Done + tests |
| Guessing a token | 256 random bits | By design |
| Reading tokens from a copy of the database | Only SHA-256 hashes are stored | Done + tests |
| Tokens in logs | Accepted only in a header, never in the address; shown once; `Debug` output hides it; the assistant removes anything that begins like one | Done + tests |
| A restored backup brings back a revoked token | `keel restore` leaves tokens out | Done + tests |
| `keel update rollback` brings back a revoked token | Not prevented; the update guide says to check | Residual risk |
| A script in a loop fills the job queue | 60 changes and 240 reads a minute for each token | Done + tests |
| A script hides what it did | Every change is in the audit log under the token's name and id | Done + tests |
