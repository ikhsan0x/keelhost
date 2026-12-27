# ADR-0035: Deploying on a push, through one public address

- Status: proposed
- Date: 2026-12-26
- Decision maker: Kevin

## Context

Automatic deploys ask the Git host for new commits every 5 minutes
(ADR-0018). That record turned webhooks down, because "the panel would have to
be reachable from the internet". The panel listens on `127.0.0.1` only and is
reached through an SSH tunnel; that is its strongest protection and has to
stay. The owner wants a push to be live as soon as it is built.

API tokens (ADR-0034) let a CI job deploy, but it also needs a way in from
outside. Git hosts cannot send a token: they choose their own headers.

## Options

1. **What the internet reaches.** (a) The panel, behind a login. (b) A path
   on each app's own domain. (c) One name of its own that leads to a second,
   much smaller listener.
2. **What a webhook does.** (a) Deploys the commit it names, or (b) only makes
   the panel ask the Git host now.
3. **How a sender proves itself.** (a) A secret address, (b) a signature or
   secret per app, as each Git host does it, or (c) the addresses of the Git
   hosts.

## Recommendation

1c, 2b and 3b.

1a would put sign-in, and any mistake in 120 endpoints, in front of everyone.
1b needs no new DNS record but mixes the panel into the app: the app's
address list (ADR-0029) would lock the Git host out, and an app without a
route would have no webhook. 3c changes without notice, does not exist for a
self-hosted GitLab, and says nothing about whose webhook it is.

### What is open

One host name that no app uses, such as `hooks.example.com`. **It is closed
until the owner opens it in Settings**, with a fresh second factor. Three
requests get an answer there:

| Request | Who | What it does |
| --- | --- | --- |
| `POST /hooks/<id>` | a Git host, with the webhook's secret | the panel looks at the app's branch now |
| `POST /api/apps/<app>/deploy` | an API token with `deploy` for that app | the same as in ADR-0034 |
| `GET /api/jobs/<id>` | an API token | how a job of its app went |

Everything else is a 404. This is enforced twice, by two programs:

- **Caddy.** The helper gets a new operation, `caddy.set_public_api` (protocol
  v18), whose only argument is the name. Methods, paths and port are constants
  in the helper. A compromised panel cannot use it to publish its own port or
  another service; `caddy.apply_route` still refuses both ports of the panel.
  Only HTTPS is passed on, and cookies are removed.
- **The panel.** A second listener on `127.0.0.1:8471` with a router of its
  own. The panel's router, with its pages and sign-in, is not behind it. It
  answers only while the setting exists and only to that name, drops cookies
  again, and has no endpoint that a session could use.

If another program has port 8471, the panel starts without this listener,
refuses to open the address, and removes a route that is still there.

### Webhooks

- **One for each app**, made on the app's page. Its address ends in 128 random
  bits, so a stranger cannot list apps or find one. The address is no proof;
  the secret is.
- **The secret** is 256 random bits, written as `whsec_` and base64. It is
  shown once and stored sealed with the master key, because a signature
  cannot be checked with a hash. One form fits every host:

| Git host | Proof |
| --- | --- |
| GitHub, Gitea, Forgejo (Codeberg) | HMAC-SHA256 of the body in `X-Hub-Signature-256` (or `X-Gitea-Signature`, `X-Forgejo-Signature`) |
| Bitbucket Cloud | the same in `X-Hub-Signature` |
| GitLab | the secret itself in `X-Gitlab-Token`, or a signing token (`webhook-signature`, GitLab 19 and later) |

- **A webhook is only a reason to look.** The panel then asks the Git host for
  the branch's newest commit, exactly as every 5 minutes, with the checks of
  ADR-0010 and ADR-0020. Nothing from the request is used to choose what is
  deployed. So these need no defence of their own:
  - *Replay.* A recorded request sent again finds no new commit.
  - *A wrong branch or commit in the body.* The app's own branch is asked for.
    The body's branch is read only to skip a useless look.
- The rules of ADR-0018 stay: the app's switch for automatic deploys must be
  on, each commit is deployed once, stopped apps are left alone, and after a
  rollback the next commit is waited for.
- A sender that proved itself always gets a 2xx, also when there is nothing to
  do, because GitLab stops calling a webhook that refuses often.

### Many pushes at once

An app waits for a look at most once, however many requests come. The first
one is looked at right away, the next at the earliest 10 seconds later. While
another job of the app is open, the look waits for it: ten pushes during a
build come to one more build, of the newest commit.

A deploy asked for with a token returns the one that is already waiting, if it
has not begun: it will take whatever is newest when it does. The panel's own
button does the same.

### What a stranger can cause

- Without a webhook's address or a token: one indexed read per request, no
  body read, nothing written.
- With the address but not the secret: up to 2 MiB read within 10 seconds and
  one HMAC, a 403, and at most one database write a minute, so the owner sees
  that someone tried. No build, no question to the Git host.
- In any case at most 16 requests at the same time; more get a 503. The
  panel's own listener has no part in that limit, so the owner still gets in.
  Webhooks missed meanwhile are made up for by the 5-minute check.

Whoever has the secret can make the panel ask the Git host 6 times a minute.
Whoever can push decides what runs, as before.

### A CI job without a webhook

It calls `POST /api/apps/<app>/deploy` at the public address with a token that
has only `deploy` for that app, for example after its tests pass, and can wait
for the job. Then automatic deploys stay off for the app.

### The 5-minute check stays

It finds pushes whose webhook got lost and needs nothing from outside. Its
cost is one request to the Git host.

## Decision

(Filled in when the status becomes `accepted`.)

## Consequences

- With the address open, the internet reaches a part of the panel's process
  for the first time. A bug in the HTTP library or in one of the three
  handlers is then reachable from outside; before, it was not.
- The public address needs a DNS record and ports 80 and 443. Its name appears
  in public certificate logs, so it is not a secret.
- GitLab's secret token travels in each request, inside TLS. A signing token
  avoids that, but GitLab's form makes its own; ours can only be set through
  GitLab's API.
- Moving the address breaks every webhook until its new address is entered at
  the Git host. The DNS record of the old name stays.
- `keel restore` brings webhooks back, also one that was removed after the
  backup. It can only make the panel look.
- `keel recover` ends sessions and tokens but leaves the address and the
  webhooks: none of them is a way in.
- The panel does not create the webhook at the Git host. That would need a
  token with rights to change the repository.
- Another feature that needs a way in from outside, such as an MCP server, can
  add its path to the same address: in the helper's list and in the router,
  behind a switch of its own.
