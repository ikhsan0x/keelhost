# Caddy packaging

- `bootstrap.json`: initial Caddy config written by the installer. The admin
  API listens only on `/run/keelhost/caddy-admin.sock` with mode 0600. Caddy
  runs as the unprivileged `caddy` user, so only Caddy itself and root (the
  helper) can open the socket; the `keelhost` panel user, other local users
  and containers cannot change routing. The `keelhost` server starts with an empty `routes` array;
  `keelhost-helper` adds one route per app with id `kh-route-<app>`.
- `build-caddy.sh`: builds Caddy with `caddy-dns/cloudflare` via xcaddy for
  DNS-01 (wildcard certificates). Run in the release pipeline and signed.

To verify on a real server: `docs/runbooks/spike-real-caddy.md`.

Note: the `|0600` file-mode suffix on unix listen addresses needs to be
confirmed against the pinned Caddy version during the real-Caddy spike.
