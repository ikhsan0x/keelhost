# ADR-0034: API tokens with limited rights

- Status: proposed
- Date: 2026-12-26
- Decision maker: Kevin

## Context

Everything the panel does goes through its API, but only a browser session can
use it (ADR-0009): a cookie that ends after 30 minutes without use, and a
second factor from the last five minutes for each risky action. A script has
neither. Two later features need the same way in: deploying on a push, and an
MCP server (ADR-0025).

A token is a password that lies around in a CI system or a file. The question
is what someone can do who finds it.

## Options

1. **What a token stands for.** (a) The owner, with all rights, or (b) a
   chosen set of rights.
2. **Where the rights of an endpoint are written.** (a) In each handler, or
   (b) in one list that a request is looked up in.
3. **Actions that need a fresh second factor.** (a) Closed to tokens, (b) open
   to a token that was given the right for them, or (c) held until the owner
   confirms in the panel.

## Recommendation

1b, 2b and 3b.

### Rights

| Right | Allows |
| --- | --- |
| `read` | See apps, deployments, jobs, metrics, alerts, backups and server settings. Names of environment variables, never values |
| `logs` | Read what apps, builds and scheduled tasks print |
| `deploy` | Deploy an app from its saved source; roll back |
| `operate` | Stop, start and restart; run a schedule or a backup now |
| `configure` | Create apps; change source, limits, domains, environment, volumes, database, Redis, schedules and web protection |
| `data` | Read and change files in volumes; make and download database dumps |

- Rights do not include each other. `deploy` alone cannot list the apps. The
  one thing every token can do is ask about itself and about jobs of its apps,
  so a script that started something can wait for it.
- `configure` is not a small right. Whoever sets the image or the source of an
  app runs any program with its environment and volume. The panel says so.
- **Apps.** A token is for every app or for some. One for some apps gets the
  same answer about another app whether that exists or not, lists leave the
  others out, and it is refused wherever an endpoint is about the server.
  Setting domains counts as such: a name can be any in the owner's DNS zone.
  When an app is deleted it leaves the token for good; a later app with the
  same name is not covered.

### What no token can do

- Anything about the account: sign-in, passkeys, password, sessions, and
  making, listing or revoking tokens.
- Actions of high risk: deleting apps, databases or volumes, restoring, the
  firewall, and stored credentials (Cloudflare, backups, webhook, AI).
- Settings of the server, the audit log, and the assistant, whose questions
  cost money and whose plans the owner approves in person.

`kh_policy::token_may` refuses high risk a second time, in the handler. If one
of those endpoints were put in the list by mistake it would still say no.

### How it is enforced

- `kh-api/src/access.rs` has one list of the endpoints that are open, with the
  right and reach of each. An endpoint that is not in it refuses every token.
  **A new endpoint is closed until someone adds it there.**
- Handlers of those endpoints take `Caller`, which is a session or a checked
  token. All others take `Authed`, which refuses a request with a token. So
  opening an endpoint takes two changes, and forgetting one keeps it closed.
- A test calls every endpoint in the OpenAPI document with every right, and
  another with a token for one app, looking for the name of a second one. The
  document's `security` entries and the tables in `docs/runbooks/api.md` are
  made from the same list, so a change shows up in review.

### Medium risk without a second factor

In the browser these actions ask for a fresh factor, because a session gives
all rights and may be stolen. For a token the owner confirmed the rights with a
fresh factor when making it, and the token has no others. Option 3a would leave
nothing useful, not even a deploy; 3c does not work at night.

### The token

- `keelhost_` and 52 characters of base32: 256 random bits, easy to recognise
  for people and secret scanners. Shown once; the database has its SHA-256,
  like that of a session. The assistant's redaction knows the prefix.
- Sent as `Authorization: Bearer`. Never in the address, where proxies log it.
  Another `Authorization` header, such as one from an access proxy, is ignored
  as before.
- A request with a token is judged by the token only. A cookie next to it adds
  nothing.
- Changes that a browser marks as sent by a page (`Origin`,
  `Sec-Fetch-Site`) still have to come from the panel itself. The API sends no
  CORS headers, so a page of another address can neither send a token nor read
  an answer.
- **It always ends**: after 1 to 365 days, chosen when it is made.
- 60 changes and 240 reads a minute for each token, counted in memory. Wrong
  tokens are not counted: 256 random bits cannot be guessed, and a wrong one
  costs one indexed read.
- At most 50 tokens, each with its own name.

### The end of a token

- The owner revokes one, or all at once. Like ending a session, that needs no
  second factor.
- `keel recover` ends all of them at once, and finishing the recovery does so
  again, for one made in between.
- `keel restore` leaves them out: one that was revoked after the backup would
  work again.
- A new password or authenticator does **not** end them. They do not depend on
  either, and a routine change should not stop every script. The guide says to
  look at them after a theft.

### Audit log

Making and revoking a token are recorded with its name, id, rights, apps and
days, and making one is announced through the alert webhook. Every change made
with a token names it (`token:github-actions (1f0c…)`) in place of the user. As
for sessions, reading is recorded only for files and dumps. The panel shows
when a token was last used.

## Decision

(Filled in when the status becomes `accepted`.)

## Consequences

- The panel still listens on loopback only. A script runs on the server or
  comes through an SSH tunnel until there is an address for it from outside.
- Scripts stop when their token ends. The panel shows the date but does not
  send a warning yet.
- A token for some apps with `configure` can use the server's memory and disk
  up to the limits that the panel accepts for one app.
- Error messages of jobs and deployments can quote a line an app printed. They
  are part of `read` and of asking about a job, without `logs`.
- `keel update rollback` puts back the database from before the update, and
  with it tokens that were revoked since. The update guide says so.
- `keel lockdown`, once it exists, has to end tokens too.
