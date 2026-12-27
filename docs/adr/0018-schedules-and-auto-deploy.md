# ADR-0018: Scheduled tasks and automatic deploys

- Status: proposed
- Date: 2026-12-21
- Decision maker: Kevin

## Context

Many apps need a command run on a schedule (Laravel's `schedule:run`, a
cleanup, a report), and most panels deploy new commits by themselves.
Keelhost had neither. `CLAUDE.md` forbids shell commands and the panel
listens on `127.0.0.1` only, reached through an SSH tunnel.

## Options

Scheduled commands:

1. **The server's own cron.** Runs as a host user, outside the container.
2. **`docker exec` in the running app.** Shares the app's memory limit, so a
   heavy task can take the site down; it ends with every deploy.
3. **A one-shot container from the app's live image.**

New commits:

1. **Webhooks.** The panel would have to be reachable from the internet.
   ADR-0035 adds them later without that; option 2 stays underneath.
2. **Asking the Git host now and then.**

## Recommendation

Option 3 for commands and option 2 for commits.

### Scheduled tasks

- **Command.** A list: the program and its arguments. Nothing splits,
  expands or quotes it. An owner can name a shell that is in the image, as
  the image itself could; it still runs only in the container.
- **Schedule.** Five cron fields in UTC, with numbers, lists, ranges and
  steps. Schedules that never come, such as 30 February, are refused.
- **Container** (`docker.run_task`, protocol v8). The live deployment's
  image by digest, the app's network, current environment, limits and
  volume, and the same hardening; no published port and no restart. The
  command replaces the image's entrypoint.
- **Bounds.** 10 seconds to 1 hour, two tasks at once on the server, never
  one schedule twice, 20 schedules per app. The last 200 lines of output
  (redacted like runtime logs) and the last 30 runs are kept.
- **Left out, not queued up.** A time that comes while the previous run
  still goes, while the app is stopped, or that the panel noticed more than
  10 minutes late, is skipped.
- **Alert.** A failed scheduled run opens `task_failed`; the next success,
  or turning off or deleting the schedule, resolves it. Runs started by hand
  raise none.

### Automatic deploys

- Off by default, one switch per app that comes from Git.
- Every 5 minutes the panel asks for the branch's commit with `git
  ls-remote`, under the same locked configuration and checked address as a
  clone (ADR-0010) and with the app's token if it has one (ADR-0020).
- Each commit is dealt with once. When its deploy fails, or the owner rolls
  back, the next commit is waited for. Stopped apps and apps with a job
  under way are left alone and catch up later.

## Decision

(Filled in when the status becomes `accepted`.)

## Consequences

- A compromised panel can run any program of an app's image with that app's
  environment and volume. It could before, by deploying another image.
- Whoever can push to the branch decides what runs once the switch is on.
- A new commit goes live up to 5 minutes late, plus the build.
- Tasks use memory on top of the running app: up to its limit again, for
  each of two tasks. On a small server a heavy task can matter.
- Commands are stored in plain text and shown to everyone signed in to the
  panel. Secrets belong in the environment. The audit log names the program
  but not its arguments.
- A task that runs when its schedule or app is deleted goes on until it ends
  or meets its time limit. After a restart of the panel its run is marked
  failed although it may have finished.
- Old builds are not removed automatically yet (see the Git builds runbook),
  and automatic deploys make more of them. The `disk_full` alert warns.
- Panel and helper must be updated together.
