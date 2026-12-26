# Caddy packaging

- `bootstrap.json`: initial Caddy config written by the installer. The admin
  API listens only on `/run/caddy/admin.sock` with mode 0600 (`/run/caddy` is
  Caddy's own runtime directory; the `caddy` user cannot create files in
  `/run/keelhost`). Caddy
  runs as the unprivileged `caddy` user, so only Caddy itself and root (the
  helper) can open the socket; the `keelhost` panel user, other local users
  and containers cannot change routing. The `keelhost` server starts with one catch-all route,
  `keelhost-fallback`, that answers 404 for any hostname without an app
  route. `keelhost-helper` inserts one route per app with id
  `kh-route-<app>` in front of it, so the fallback always stays last. Its
  time and size limits are the ones in `SERVER_LIMITS` of the helper's
  `web_protection.rs` (ADR-0029).
- `caddy-keelhost.conf`: systemd drop-in for `caddy.service` that creates
  `/run/caddy` and starts Caddy from the bootstrap config, resuming the last
  config the helper applied.
- `build-caddy.sh`: builds Caddy with `caddy-dns/cloudflare` via xcaddy for
  DNS-01 (wildcard certificates). Run in the release pipeline and signed.

To verify on a real server: `docs/runbooks/spike-real-caddy.md`.

The `|0600` file-mode suffix was confirmed against Caddy 2.11.9 in the
phase 0 real-Caddy spike.
