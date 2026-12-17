# End-to-end tests (MVP)

Run against a real VPS, not a laptop. Planned per-release checks:

- External port scan after deploy (`tests/security/docker-ufw-portscan.sh`).
- SSRF to `169.254.169.254` from an app container is blocked.
- The Caddy admin socket and the helper socket are unreachable from containers.
- App isolation: an "attacker" container cannot reach another app's ports,
  volumes, secrets or logs.
