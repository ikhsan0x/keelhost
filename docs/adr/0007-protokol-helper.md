# ADR-0007: Panel ↔ helper protocol

- Status: proposed
- Date: 2026-12-17
- Decision maker: Kevin

## Context

The phase 0 spike needs a message format between `keelhost` (non-root) and
`keelhost-helper` (root). The blueprint requires a typed protocol, an explicit
version, re-validation of every argument, and fuzzing.

## Proposal (used by the spike)

- **Transport**: Unix stream socket `/run/keelhost/helper.sock`, mode 0660,
  group `keelhost`. The socket is bound inside a fresh 0700 directory next to
  its path, given mode 0660 and its group there, then renamed into place, so
  there is never a window in which the socket is open to all users. The
  helper never changes the process umask: it is process-wide, and narrowing
  it took the search bit off directories other threads were creating.
- **Peer authentication**: `SO_PEERCRED` (via `rustix`, without `unsafe`). The
  UID must be in `--allow-uid`. A rejected peer gets no answer at all.
- **Framing**: big-endian `u32` length prefix + JSON body, max. 64 KiB.
  The length is validated before allocation.
- **Version**: the `version` field is read first; any other version is
  answered with `unsupported_version` before the rest of the message is parsed.
- **Types**: `serde` with `deny_unknown_fields`; arguments use validated types
  (`AppName`, `Hostname`, `Upstream`), so bad values fail during
  deserialization. There are no free-form string fields for addresses, paths
  or commands.
- **Helper invariants** (second layer, in `bins/keelhost-helper/src/invariants.rs`):
  reserved app names, a limit on the number of hosts, no duplicates, wildcards
  only when the DNS-01 build is enabled, loopback ports ≥ 1024 and not
  2019/8470, route id derived by the helper itself (`kh-route-<app>`), dial
  target derived by the helper (`127.0.0.1:<port>` or `kh-app-<app>:<port>`).
- **Caddy admin**: the helper uses a small, home-grown HTTP/1.1 client over a
  Unix socket (the lint-arch rules forbid HTTP crates in the helper). The
  `caddy.apply_route` flow: GET routes → reject if the host is used by another
  route → PATCH `/id/kh-route-<app>` or POST to the routes array → GET it back
  and compare (verify the result).
- **Concurrency**: connections are served one at a time so Caddy/firewall
  changes don't interleave; 5-second I/O timeout, max. 32 requests per
  connection.

## Rejected alternatives

- gRPC / HTTP over a Unix socket: adds large dependencies to the root helper.
- A custom binary format: smaller, but harder to debug and audit.
  JSON + a size limit + fuzzing is enough for the low message volume.

## Decision

(Filled in when the status becomes `accepted`.)

## Consequences

- Every new operation = an `Operation` variant + invariant + tests in
  `tests/security/` + a fuzz target update.
- Hash-bound approval for destructive operations will add a passkey
  assertion field to the request (a protocol version change).

## Update: protocol v2 (phase 1)

Phase 1 bumps `PROTOCOL_VERSION` to 2. A v1 peer gets `unsupported_version`.

New operations, all with typed arguments and helper-side invariants:

| Operation | Arguments | What the helper does |
|---|---|---|
| `caddy.remove_route` | `app` | `DELETE /id/kh-route-<app>`; unknown id means `existed: false`. |
| `docker.pull_image` | `image` (`ImageRef`) | Pulls through the Engine API, checks the progress stream for errors, returns the content digest. |
| `docker.ensure_network` | `app` | Creates bridge network `kh-net-<app>` with Keelhost labels if missing. |
| `docker.run_app` | `app`, `deployment`, digest-pinned `image`, `container_port`, `host_port`, `limits`, `env` | Creates `kh-app-<app>-d<deployment>` with fixed hardening, reads it back, verifies it, then starts it. On any failure the container is force-removed. |
| `docker.remove_app_container` | `app`, `deployment` | Force-removes the container (never its volumes) if it carries Keelhost labels for that app. |
| `docker.app_status` | `app`, `deployment` | State, restart count, OOM flag; `missing` if absent. |

Rules that hold for every Docker operation:

- The helper derives every name (`kh-app-…`, `kh-net-…`) itself. The request
  never names a container, network, path, mount or capability.
- `docker.run_app` has no field for privileged mode, extra capabilities, bind
  mounts, host networking or devices, so none can be requested. The container
  always gets `CapDrop: ALL`, `no-new-privileges`, a read-only root filesystem,
  a 64 MiB `noexec` tmpfs on `/tmp`, memory (= memory+swap), CPU and pids
  limits, the `local` log driver (10 MB × 3), `Init`, and a single port
  published on `127.0.0.1` inside the app port range (default 20000–29999).
- Only digest-pinned images run, so what was pulled and checked is what runs.
- After create, the helper inspects the container and refuses to start it if
  the daemon reports anything weaker (privileged, added capabilities, a port
  bound beyond loopback, bind mounts, a host namespace, missing limits).
- Remove and status only act on containers labelled `keelhost.managed=true`
  with the matching `keelhost.app`, so the panel cannot use them on other
  containers on the host.
- A Caddy route may only target a loopback port inside the app port range.
  Caddy runs on the host and cannot resolve container names, so deployments
  use `Upstream::Loopback` with the port the helper published.

Deferred: the passkey-signed approval for destructive operations arrives with
phase 4; until then the panel's own policy gate (TOTP step-up) is the check.
Host firewall rules (`DOCKER-USER` drops for the metadata address and for
traffic from app networks to the host) are installed by a static script and
unit at install time, not by a helper operation.

## Update: protocol v3 (phase 2)

Phase 2 bumps `PROTOCOL_VERSION` to 3. A v2 peer gets `unsupported_version`.

| Operation | Arguments | What the helper does |
|---|---|---|
| `docker.stats` | none | Lists containers labelled `keelhost.managed=true`, keeps only those whose `keelhost.app`/`keelhost.deployment` labels are valid and whose name is the derived `kh-app-<app>-d<deployment>`, inspects each again, and for running ones reads one stats sample (`stream=false&one-shot=true`). Returns cumulative CPU time, memory (usage minus inactive file cache, as `docker stats` shows it), memory limit, network and block I/O bytes, pids, state, restart count and OOM flag. At most 128 containers per answer (`truncated` says if more exist). |

`docker.stats` is read-only and takes no arguments, so the panel cannot
point it at a container by name. Foreign containers are never inspected.

`caddy.apply_route` now inserts a new route at the front of the routes array
(`PUT …/routes/0`) instead of appending. The bootstrap config ends with a
catch-all route `keelhost-fallback` (`static_response` 404) that must stay
last, so a hostname without an app route gets 404 instead of an empty 200.
The helper never addresses that route: it only reads, patches and deletes
`kh-route-<app>` ids.

## Update: protocol v4 (phase 2, Git builds)

Builds from Git bump `PROTOCOL_VERSION` to 4. A v3 peer gets
`unsupported_version`. See ADR-0010 for the design.

| Operation | Arguments | What the helper does |
|---|---|---|
| `docker.build_image` | `app`, `build` (1 to 999999999), `dockerfile` (relative path inside the context, no `..`), `limits` (`memory_mib` 128 to 16384, `cpu_millis`) | Opens `<build dir>/<app>/<build>.tar` with `openat2` (no symlinks), checks it is a regular file owned by an allowed panel UID with one link and at most 512 MiB, streams it to `POST /build` with a fixed query (tag `keelhost.invalid/<app>:b<build>`, Keelhost labels, `networkmode=kh-net-<app>`, memory and CPU limits, `rm`, `forcerm`, `pull`, `version=1`), reads the output stream (16 MiB cap), checks the image carries the Keelhost labels for that app and returns `keelhost.invalid/<app>@<image id>`. On failure the error message holds the last lines of output after a fixed marker. |

Other changes in v4:

- `docker.run_app` accepts a built image only for its own app, and after
  creating the container checks that it runs exactly that image ID.
- `docker.pull_image` refuses `keelhost.invalid` names.
- The helper serves each connection on its own thread (at most 8). Builds
  hold a build lock; every other operation holds the operations lock, so a
  build does not block them.

## Update: protocol v6 (runtime logs, stop and start)

A v5 peer gets `unsupported_version`. See ADR-0016 for the design.

| Operation | Arguments | What the helper does |
|---|---|---|
| `docker.app_logs` | `app`, `deployment`, `lines` (1 to 500) | Checks the container's labels, reads its newest log entries (10 MiB cap), removes control characters, replaces the container's own environment values with `[NAME]` and returns at most 48 KiB of lines. |
| `docker.stop_app` | `app`, `deployment` | Checks the labels, then stops the container with 10 seconds of grace. Stopping a stopped container succeeds (`was_running: false`). |
| `docker.start_app` | `app`, `deployment` | Checks the labels and that any bind mount is the app's own mounted volume, then starts the existing container. It creates and changes nothing else. |

## Update: protocol v7 (file manager)

A v6 peer gets `unsupported_version`. See ADR-0017 for the design. Every
path is relative to the app's `data/` directory and opened without
following links or leaving the volume.

| Operation | Arguments | What the helper does |
|---|---|---|
| `volume.list_dir` | `app`, `path`, `offset` | Returns up to 500 entries (48 KiB) with kind, size and time, folders first. |
| `volume.read_file` | `app`, `path`, `offset` | Returns up to 28 KiB of a regular file as hex, with its size and version. |
| `volume.write_file` | `app`, `path`, `upload` (number), `write` (`create`, `replace` or `update` with a version) | Opens `<upload dir>/<upload>.bin` like a build context, copies at most 100 MiB to a temporary file and renames it into place. |
| `volume.make_dir` | `app`, `path` | Creates one directory. |
| `volume.rename` | `app`, `from`, `to` | Moves within the volume; never replaces anything. |
| `volume.remove` | `app`, `path`, `recursive` | Removes a file or an empty directory, or a tree when `recursive` is set. |

A path that does not exist gives the new error code `not_found`.

## Update: protocol v8 (scheduled tasks)

A v7 peer gets `unsupported_version`. See ADR-0018 for the design.

| Operation | Arguments | What the helper does |
|---|---|---|
| `docker.run_task` | `app`, `schedule` (number), `image` (pinned), `command` (1 to 32 arguments, 8 KiB in all, the first a program name), `timeout_secs` (10 to 3600), `limits`, `env`, `volume` | Removes ended leftovers, creates `kh-task-<app>-s<schedule>` with the same hardening as an app container but without ports or restarts, checks it as Docker created it, starts it, waits, stops it at the time limit, and returns the exit code and the last 200 output lines, redacted like `docker.app_logs`. The container is always removed. At most two tasks run at once, and never one schedule twice (`conflict`). |

The connection stays open while the task runs. The operations lock is held
only until the container has started, so other operations go on meanwhile.

## Update: protocol v9 (databases)

A v8 peer gets `unsupported_version`. See ADR-0019 for the design.

| Operation | Arguments | What the helper does |
|---|---|---|
| `database.run` | `app`, `image` (the official `postgres`, pinned), `password` (32 to 64 hex digits), `memory_mib` (128 to 16384) | Stops and removes the app's database container if there is one, creates `kh-db-<app>` with the hardening of an app container, on the app's network as `db`, with the volume `<app>.db` and no ports, checks it as Docker created it and starts it. |
| `database.status` | `app` | Reads the state and whether PostgreSQL answers; if not, also its last 5 log lines, redacted. |
| `database.remove` | `app` | Stops and removes the container and deletes the dump. Never the volume. |
| `database.dump` | `app` | Runs a fixed `pg_dump` in the container and stores the output as `dumps/<app>.dump` under the volume directory (root, 0600). Replaces the last dump only when it is complete; stops before the disk's reserve is used. |
| `database.read_dump` | `app`, `offset` | Returns up to 28 KiB of that file, with its size and version. |

`volume.ensure` takes a `kind` (`app` or `database`), and `volume.list`
reports it. Dumps have a lock of their own, so a long one does not hold up
other operations.

## Update: protocol v10 (host firewall)

A v9 peer gets `unsupported_version`. See ADR-0022 for the design.

| Operation | Arguments | What the helper does |
|---|---|---|
| `firewall.status` | none | Returns the rules, a trial that is running, whether the kernel has the rules, the SSH ports, the ports in use on public addresses and whether ufw is on. |
| `firewall.apply` | `base` (the revision the change starts from), `rules`: `enabled`, `allow` (at most 32: `transport`, `ports`, `from`, `note`), `block` (at most 200: `net`, `note`) | Loads the rules and starts a trial of 120 seconds. `conflict` when another trial runs or `base` is old. |
| `firewall.confirm` | `trial` | Saves the rules on trial. |
| `firewall.revert` | `trial` | Goes back to the saved rules. |

Without a confirmation the helper goes back by itself. No argument can name
the SSH ports.

## Update: protocol v12 (SSH guard)

An older peer gets `unsupported_version`. See ADR-0028 for the design.

| Operation | Arguments | What the helper does |
|---|---|---|
| `ssh_guard.status` | none | Returns whether it is on and reading sshd's messages, and the blocked addresses with the time left (at most 200, and how many there are). |
| `ssh_guard.set` | `enabled` | Turns it on, or off with every block lifted. |
| `ssh_guard.release` | `net` (an IPv4 address, or an IPv6 address or /64) | Lifts one block. |

No operation can block an address.

## Update: protocol v13 (web protection)

An older peer gets `unsupported_version`. See ADR-0029 for the design.

`caddy.apply_route` has a new required field `protection`: `enabled`, and
`allow_from` with at most 32 addresses or networks (empty means everyone).
The helper turns it into Caddy handlers in front of the app, and also sets
the server's time and size limits when they are missing.

## Update: protocol v14 (volumes in backups)

An older peer gets `unsupported_version`. See ADR-0023 for the design.

| Operation | Arguments | What the helper does |
|---|---|---|
| `volume.export` | `app` | Answers `stream_ready`, sends the app's volume as one archive, and then answers `volume_exported` with the number of files and bytes, whether nothing could change meanwhile, and which files were left out. |
| `volume.import` | `app`, `delete_first` | Refuses (`conflict`) while a container of the app runs. Answers `stream_ready`, reads an archive, replaces the volume's files with it, and answers `volume_imported`. |

A volume does not fit a frame, so its data travels between the two answers
in chunks: a big-endian `u32` length of at most 64 KiB and that many bytes. A
length of zero ends the data. A connection that ends anywhere else means
that the data is not complete. The helper closes the connection after the
second answer, and serves one transfer at a time.

## Update: protocol v16 (disk space)

An older peer gets `unsupported_version`. See ADR-0030 and ADR-0031 for the
design.

| Operation | Arguments | What the helper does |
|---|---|---|
| `volume.grow` | `app`, `kind`, `size_mib` | Takes the additional space, enlarges the image and has `keelhost-volumes.service` enlarge the mounted filesystem. Never makes one smaller. Answers `volume_ready` with the size. |
| `volume.destroy` | `app`, `kind` | Refuses (`conflict`) while any container mounts the volume. Has it unmounted, then deletes the image and everything in it. Answers `volume_destroyed`. |
| `docker.clean_images` | `keep` (up to 500 digests), `drop` (up to 50 pinned images), `dry_run` | Removes images that Keelhost built and `keep` does not hold, the pulled ones in `drop`, and those without a name. Never one that a container uses. Answers `images_cleaned` with how many went and what is left. |

`volume.ensure` accepts a volume that is larger than asked for and answers
with its real size.

## Update: protocol v17 (MariaDB and Redis)

An older peer gets `unsupported_version`. See ADR-0027 for the design.
WordPress (ADR-0026) needs no operation of its own.

| Operation | Arguments | What the helper does |
|---|---|---|
| `database.run` | now also `engine` (`postgres` or `mariadb`); `image` must be the official one of that engine, pinned | As before, with the user, folder, options and health check of that engine. `database.status` and `database.dump` read the engine from the container. |
| `cache.run` | `app`, `image` (the official `redis`, pinned), `password` (32 to 64 hex digits), `memory_mib` (32 to 16384) | Stops and removes the app's Redis if there is one, creates `kh-cache-<app>` with the hardening of an app container, on the app's network as `redis`, with no volume and no ports, checks it as Docker created it and starts it. |
| `cache.status` | `app` | Reads the state and whether Redis answers; if not, also its last 5 log lines, redacted. |
| `cache.remove` | `app` | Stops and removes the container. |

## Update: protocol v18 (public address)

An older peer gets `unsupported_version`. See ADR-0035 for the design.

| Operation | Arguments | What the helper does |
|---|---|---|
| `caddy.set_public_api` | `host` (one name, no wildcard, or `null`) | Creates or replaces the route `kh-public-api`, which passes three kinds of HTTPS requests to `127.0.0.1:8471` and answers 404 to the rest; `null` removes it. Refuses (`conflict`) a name that an app's route has. |

The paths, methods and port are constants in the helper. The firewall never
opens port 8471, as with 8470.
