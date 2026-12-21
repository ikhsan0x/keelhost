# ADR-0016: Runtime logs, and stopping an app

- Status: proposed
- Date: 2026-12-21
- Decision maker: Kevin

## Context

The panel showed build logs only. To see why an app fails, or to stop it for
a while, the owner needed SSH and Docker commands. Both need the Docker
socket, so both need new helper operations.

App output is untrusted text and often contains secrets: programs print
their connection string when they cannot connect. The rule is that no secret
value reaches the UI.

## Options

Where to remove secrets from the output:

1. **In the browser or the panel.** The secret has already left the helper.
   The panel also only knows the values set now, not the ones the running
   container was started with.
2. **In the helper**, with the environment of that very container, which the
   helper reads from Docker anyway to check the labels.

How to remember that an app is meant to be down: only in Docker (the monitor
then cannot tell a stopped app from a crashed one), or as a flag on the app.

## Recommendation

Option 2, and a `stopped` flag on the app (migration `0008`).

- **Operations** (protocol v6): `docker.app_logs`, `docker.stop_app`,
  `docker.start_app`. They name an app and a deployment; the helper derives
  the container name and checks its labels first.
- **Logs.** The newest 1 to 500 lines, at most 48 KiB and 2000 characters
  per line. Terminal escapes and control characters are removed. Every
  environment value of 6 bytes or more, every line of a multi-line value and
  the password inside a URL become `[NAME]`. This happens before a line is
  cut, so no half of a secret stays. Reading needs a session. Logs are not
  stored by the panel and never go to the AI.
- **Stop, start, restart** are jobs, so they never run at the same time as a
  deploy of the same app. They need a recent second factor and are audited.
  An app has 10 seconds to exit before Docker kills it.
- **Start** uses the container as it was created. If it has a bind mount,
  that must be exactly the app's own mounted volume.
- **Monitoring** skips a stopped app and resolves its open alerts, except
  `volume_full`. A deploy or rollback that goes live clears the flag.

## Decision

(Filled in when the status becomes `accepted`.)

## Consequences

- Redaction is a safety net, not a guarantee. Values shorter than 6 bytes
  and encoded forms (base64, URL or JSON escapes) are not recognized, nor
  are secrets that do not come from the environment.
- A value such as a public host name is hidden too, because the helper
  cannot tell which variables are secret.
- Visitors of a stopped app get an error from Caddy; there is no
  maintenance page.
- A restart keeps the old settings and variables. Changes need a deploy.
- Logs of a container end when a deploy replaces it.
