# Monitoring, alerts and the audit log

What the panel watches on its own, where the data lives and how to get
alerts out of the server.

## What is sampled

| Source | Every | Every on hosts with ~1 GiB RAM or less | Read from |
| --- | --- | --- | --- |
| Host CPU, load, memory, swap, disk, network | 5 s | 10 s | `/proc` and `statvfs` of the state directory |
| Each app container: state, restarts, OOM, CPU, memory, network, block I/O, pids | 10 s | 20 s | helper `docker.stats` (managed containers only) |
| Each live app: HTTP probe of its loopback port | 30 s | 30 s | the panel itself |

Samples go to `metrics.db` next to `state.db` and are kept for 7 days.
Pruning runs hourly in batches, then checkpoints the WAL, so the file stays
small on a 1 GB VPS. Charts average samples into about 120 points per range
(1 h, 6 h, 24 h, 7 d).

## Alert rules

| Alert | Opens when | Resolves when |
| --- | --- | --- |
| `disk_full` | disk above 85 % | at or below 85 % |
| `memory_high` | memory above 90 % for 5 minutes | at or below 90 % |
| `cpu_high` | an app at or above 90 % of its CPU limit for 10 minutes | below that |
| `app_down` | 3 probes in a row fail | the next probe succeeds |
| `restart_loop` | 3 or more restarts within the last 10 minutes | fewer than 3 in the last 10 minutes |
| `oom_killed` | Docker reports the container was killed for memory | Docker no longer reports it (after a restart) |

`database_down` and `cache_down` work like `app_down`, for an app's database
and its Redis.

`task_failed` does not come from the samples: it opens when a scheduled run
fails (error code, time limit or out of memory) and resolves on the next
success, or when the schedule is turned off or deleted. The app's Schedule
tab, under History, shows what the task printed.

An app the owner stopped is not checked: its open alerts are resolved and no
new ones appear, except `volume_full`. Checks resume when it is started or
deployed.

Alerts live in `state.db` (`alerts` table). Opening and resolving each one
is written to the audit log as `alert.open` and `alert.resolve` by the actor
`system`. An alert for an app that was deleted resolves on the next sample.

## Alert webhook

Settings → Alert webhook stores one HTTPS URL, sealed with the master key
like the Cloudflare token. The URL is never returned by the API or written
to logs; the audit log records only its host. The panel refuses:

- anything that is not `https://`, or carries a user name or password;
- hosts that resolve to private, loopback, link-local, CGNAT, documentation
  or multicast addresses (checked when saving and again on every send, and
  the request is pinned to the address that was checked);
- redirects and proxies.

Each alert posts JSON with `text` (Slack) and `content` (Discord) set to a
one-line message, plus an `alert` object with `key`, `kind`, `subject`,
`firing`, `message` and `at`. Sending a test needs a session with a recent
second factor at medium risk; saving or removing the URL needs high risk.

Messages about the owner's account, such as a new passkey, a changed
password or an opened public address, go to the same webhook with a `notice` object in place of `alert`
([account.md](account.md)).

## Audit log

The Audit log page reads `GET /api/audit` newest first, 50 at a time, with
filters by action prefix. "Check integrity" recomputes the hash chain from
the first entry and names the first entry that does not match.

## Not tested yet

- `docker.stats` has run only against the fake Docker API in the tests,
  not a real Docker daemon.
- The webhook has not posted to a real Slack or Discord endpoint.
- Sampling has not been measured for CPU and memory cost on a 1 GB VPS.
