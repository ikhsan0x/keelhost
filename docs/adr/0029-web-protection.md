# ADR-0029: Protecting apps before a request reaches them

- Status: proposed
- Date: 2026-12-26
- Decision maker: Kevin

## Context

Caddy passes every request for an app's domain to the app as it is. Most
attacks on small sites are not clever: scanners ask every domain for
`/.env` and `/.git/config`, which some deploys publish by accident, and open
many connections that send almost nothing. Some apps, such as an admin tool
or a staging site, should not be public at all, and today every app is.

Keelhost ships plain Caddy with one extra module (Cloudflare DNS). A real
web application firewall (Coraza with the OWASP rules) or rate limiting per
visitor needs more modules, memory and tuning per app.

## Options

1. **Leave it to each app.** Correct in theory; most apps do none of it.
2. **Coraza with the OWASP Core Rule Set.** Blocks much more, and also
   blocks real visitors until someone tunes it. Tens of MB of memory.
3. **A short fixed list in Caddy's own modules**, on by default, with one
   switch per app and an optional list of addresses.
4. **Tell owners to use Cloudflare's proxy.** Good advice, but not everyone
   can or wants to.

## Recommendation

Option 3. Options 2 and 4 stay possible later.

**For every app, with one switch (on by default):**

- Requests for files that should never be public get a 404: `.env` and
  `.env.*`, `.git`, `.svn`, `.hg`, `.aws`, `.ssh`, `.docker`, `.htpasswd`,
  `.npmrc` and `.DS_Store`, in any folder. Caddy compares the decoded path
  without regard to case, so `/%2eENV` is the same file.
  `/.well-known/` stays reachable.
- `Strict-Transport-Security: max-age=15552000` (half a year, this host
  only) and `X-Content-Type-Options: nosniff`, each only when the app does
  not send it. `Server` and `X-Powered-By` are removed.

No `X-Frame-Options` and no `Content-Security-Policy`: Keelhost cannot know
whether an app is meant to be embedded or which scripts it loads.

**Optionally for one app:** up to 32 addresses or networks that may open it.
Everyone else gets a 403 from Caddy, before the app sees anything.
Certificates still work: Caddy answers the HTTP-01 challenge itself.

**For the whole server:** a request's head must arrive within 10 seconds and
fit 64 KiB, and an idle connection ends after 2 minutes. Uploads and
downloads may take as long as they need. Caddy goes on from its last
configuration after a restart, so the helper adds these limits to an
existing server when it next applies a route.

**How.** `caddy.apply_route` gets a `protection` field with the switch and
the addresses (protocol v13). The helper builds the Caddy configuration; the
panel sends no paths, headers or handlers. The settings are stored in
`app_web_protection`; an app without a row has the defaults.

## Decision

_Not decided yet._

## Consequences

- An app from before this gets the protection with its next deploy, or when
  its web protection or domains are saved.
- An app that shows files by such names, for example a Git web interface,
  needs the switch off.
- HSTS makes browsers refuse plain HTTP for that host for half a year. That
  matters only if the domain later moves to a server without HTTPS.
- Behind Cloudflare's proxy (orange cloud) Caddy sees Cloudflare's
  addresses, so the address list would refuse everyone. Records Keelhost
  creates are not proxied.
- This does not replace updates of the app itself, and it does not limit how
  often one visitor asks.
