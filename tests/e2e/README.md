# End-to-end tests (MVP)

`browser/run.sh` signs in, uses a passkey and recovers the account in Chrome,
against a panel on the same machine. CI runs it too.

The rest runs against a real VPS, not a laptop. Planned per-release checks:

- External port scan after deploy (`tests/security/docker-ufw-portscan.sh`).
- SSRF to `169.254.169.254` from an app container is blocked.
- The Caddy admin socket and the helper socket are unreachable from containers.
- App isolation: an "attacker" container cannot reach another app's ports,
  volumes, secrets or logs.

`vultr/` holds the first of these: a manual workflow
(`.github/workflows/e2e-vultr.yml`) that installs Keelhost on a throwaway
Vultr VPS, runs the checks above except app isolation, and deletes the
server. See `docs/runbooks/e2e-vultr.md`.
