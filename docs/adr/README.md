# Architecture Decision Records

One file per decision. Status: `proposed` (suggested, not decided yet),
`accepted`, `superseded by ADR-XXXX`, or `rejected`.

| ADR | Title | Status |
| --- | --- | --- |
| [0001](0001-model-dua-proses.md) | Two-process model: non-root panel + root helper | proposed |
| [0002](0002-lisensi.md) | License: GPL-3.0 | accepted |
| [0003](0003-monetisasi.md) | Monetization model | proposed |
| [0004](0004-provider-llm-default.md) | Default LLM provider | proposed |
| [0005](0005-php-wordpress.md) | PHP/WordPress: container template or native PHP-FPM | proposed |
| [0006](0006-docker-rootless.md) | Rootful vs rootless Docker | proposed |
| [0007](0007-protokol-helper.md) | Panel ↔ helper protocol | proposed |
| [0008](0008-versi-frontend.md) | Frontend stack versions (SvelteKit 3) | proposed |
| [0009](0009-secrets-and-sessions.md) | Secrets, credentials and sessions | proposed |
| [0010](0010-git-builds.md) | Building apps from Git (Dockerfile and static sites) | proposed |
| [0011](0011-backups.md) | Off-site backups with restic | proposed |
| [0012](0012-app-volumes.md) | App volumes with a fixed size | proposed |
| [0013](0013-ssh-hardening.md) | Hardening SSH without locking the owner out | proposed |
| [0014](0014-static-demo.md) | A static demo of the web UI on GitHub Pages | proposed |
| [0015](0015-app-changes-and-rollback.md) | Changing an app and rolling back | proposed |
| [0016](0016-runtime-logs-and-stopping-apps.md) | Runtime logs, and stopping an app | proposed |
| [0017](0017-file-manager.md) | File manager for an app's volume | proposed |
| [0018](0018-schedules-and-auto-deploy.md) | Scheduled tasks and automatic deploys | proposed |
| [0019](0019-databases.md) | A PostgreSQL database per app | proposed |
| [0020](0020-private-repositories.md) | Access to private Git repositories | proposed |
| [0021](0021-passkeys-and-account-recovery.md) | Passkeys, managing two-factor, and account recovery | proposed |
| [0022](0022-host-firewall.md) | A host firewall that cannot lock the owner out | proposed |
| [0023](0023-volume-backups.md) | App volumes in backups | proposed |
| [0024](0024-releases-and-updates.md) | Signed releases and updating a server | proposed |
| [0025](0025-assistant.md) | The assistant: checks, questions and approved plans | proposed |
| [0026](0026-app-templates.md) | App templates, WordPress first | proposed |
| [0027](0027-mariadb-and-redis.md) | MariaDB and Redis per app | proposed |
| [0028](0028-ssh-login-guard.md) | Blocking addresses that guess SSH passwords | proposed |
| [0029](0029-web-protection.md) | Protecting apps before a request reaches them | proposed |
| [0030](0030-larger-volumes-and-deleting-them.md) | Making volumes larger, and deleting them | proposed |
| [0031](0031-image-cleanup.md) | Removing old images | proposed |
| [0032](0032-automatic-detection.md) | Building a repository without a Dockerfile | proposed |
| [0034](0034-api-tokens.md) | API tokens with limited rights | proposed |
| [0035](0035-deploy-on-push.md) | Deploying on a push, through one public address | proposed |
| [0036](0036-mcp-server.md) | An MCP server for AI apps | proposed |

To accept an ADR: change its status to `accepted`, fill in the date and the
"Decision" section, then commit with the message `docs(adr): accept ADR-XXXX`.

Template: [`0000-template.md`](0000-template.md).
