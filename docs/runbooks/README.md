# Runbooks

Operations and spikes:

- [docker-vs-ufw-port-scan.md](docker-vs-ufw-port-scan.md): Docker vs UFW port scan spike on a 1 GB VPS.
- [spike-real-caddy.md](spike-real-caddy.md): the helper against a real Caddy.
- [install.md](install.md): install Keelhost on a VPS with the phase 1 installer.
- [account.md](account.md): passkeys, a new phone, lost devices, and getting back in with `keel recover`.
- [api.md](api.md): API tokens for scripts and CI: making one, calling the API, errors, and a token that leaked.
- [deploy-on-push.md](deploy-on-push.md): the public address, webhooks for GitHub, GitLab and others, and deploying from CI.
- [update.md](update.md): `keel update`, going back, and what to do when an update fails.
- [release.md](release.md): for the maintainer: the release key, publishing a release, changing the key.
- [assistant.md](assistant.md): checks, setting up an AI provider, approving plans and `keel ai off`.
- [mcp.md](mcp.md): connecting Claude Code, Claude Desktop or another AI app, what it can do, and turning it off.
- [databases.md](databases.md): an app's PostgreSQL or MariaDB database, its Redis, dumps and loading them.
- [wordpress.md](wordpress.md): the WordPress template: creating a site, updates, Redis, email and what goes wrong.
- [monitoring.md](monitoring.md): what the panel samples, alert rules, the alert webhook and the audit log.
- [git-builds.md](git-builds.md): apps built from Git, build failures and build logs.
- [backups.md](backups.md): off-site backups to S3/R2 and restoring on a new server.
- [volumes.md](volumes.md): app volumes: their size limit, making them larger, deleting them; and old images.
- [ssh.md](ssh.md): key-only SSH with `keel ssh`, the connection rate limit, and getting back in after a lockout.
- [firewall.md](firewall.md): the host firewall: open ports, blocked addresses, and getting back in.
- [web-protection.md](web-protection.md): hidden files, security headers, and who can open an app.
- [e2e-vultr.md](e2e-vultr.md): the manual real-server test on a throwaway Vultr VPS, what it costs and what it checks.

Incident runbooks (not written yet, target before beta): compromised app,
stolen owner session, fully compromised server (move to a new VPS from a
locked backup).
