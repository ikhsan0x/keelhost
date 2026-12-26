# ADR-0019: A PostgreSQL database per app

- Status: proposed
- Date: 2026-12-22
- Decision maker: Kevin

## Context

Most apps need a database, and most panels offer one. Until now an owner had
to use an outside service or run a database as an app, which would publish
it through Caddy and cannot be reached by another app's network anyway.

## Options

1. **One database server for all apps.** Uses the least memory, but a slow or
   hacked app reaches the server that holds everyone's data, and needs roles
   and grants managed by the panel.
2. **One server per app, on that app's network.**
3. **A database on the host.** Outside the containers and their limits.

## Recommendation

Option 2, PostgreSQL 18 first. MariaDB can follow the same pattern (it does,
in ADR-0027).

- **Hardening.** The official Alpine image runs with everything an app
  container has: no capabilities, read-only root, `no-new-privileges`,
  memory, CPU and process limits, `noexec` volume, user namespace. It is
  started as its own user (uid 70), so it never needs root. Tried first with
  the production Docker settings; nothing had to be loosened. It only needs
  a second small `tmpfs` for its socket.
- **Reach.** On the app's own network under the name `db`, no port on the
  host. Passwords use SCRAM.
- **Helper** (protocol v9): `database.run`, `status`, `remove`, `dump` and
  `read_dump`. A request names the app, a pinned `postgres` image, a hex
  password and a memory limit. User, paths, options and the dump command are
  fixed in the helper, which refuses any other image.
- **Storage.** A volume of its own (`<app>.db`), separate from the app's and
  out of the file manager's reach. The server's log of changes is limited to
  a quarter of it.
- **Password.** Random, sealed with the master key, never shown. A deploy
  gives the app `DATABASE_URL`, `DB_URL` and the `PG*` variables; one the owner set
  wins.
- **Minor versions.** Saving the settings pulls the newest `18-alpine` and
  restarts. A new major version cannot read the old files and needs a way to
  convert them first.
- **Dumps.** `pg_dump` runs in the database's container and the helper
  writes a file only root can read; the panel fetches it in pieces. Every
  backup makes a fresh dump of each database and stores it with the panel's
  data. If one fails, the backup still runs and an alert names the database.
- **Removing** a database or its app removes the container and the dump. The
  volume and the password stay, so a new database finds the data again.
- **Alerts.** `database_down` after three failed checks, and `volume_full`
  for its volume.

## Decision

(Filled in when the status becomes `accepted`.)

## Consequences

- Each database takes about 50 MiB of memory when idle, up to its limit.
- The app's user owns the server (it is a superuser), so that extensions and
  migrations work. An attacker in the app can run programs in the database's
  container, which holds nothing but that app's data and is confined alike.
- A compromised panel can read every database through a dump. It holds the
  passwords already.
- A full volume stops PostgreSQL until there is room. The volume can be made
  larger while the database runs (ADR-0030), but never smaller.
- Making a dump needs free disk space for it; the helper stops before the
  server's reserve is touched.
- Loading a dump is done by hand (see the databases runbook).
- Panel and helper must be updated together.
