# ADR-0027: MariaDB and Redis per app

- Status: proposed
- Date: 2026-12-26
- Decision maker: Kevin

## Context

ADR-0019 gave each app a PostgreSQL server of its own and left MariaDB for
later. WordPress (ADR-0026) needs MariaDB, and many other apps want MariaDB
or a Redis for caching and queues.

## Options

1. **A second engine for the app's one database, and Redis next to it.**
2. **Any number of services per app,** each with a name. More flexible, but
   needs names, a page and a password for each, and a way to clean them up.

## Recommendation

Option 1. One database and one Redis cover the apps Keelhost is for.

**MariaDB**

- `database.run` takes an `engine`, `postgres` or `mariadb` (protocol v14).
  The helper pairs each with its official image, user, options, health check
  and dump command, and refuses an image of the other.
- MariaDB 12.3, which gets fixes for longer than the short-lived releases. It
  runs as uid 999 with the hardening of ADR-0019. The app's user owns only its
  own database; `root` has a random password nobody knows.
- Both engines use the volume `<app>.db`, in folders of their own, so one
  never opens the files of the other. To change the engine, remove the
  database first; the old data stays in the volume until that is deleted.
- A dump is SQL made with `mariadb-dump`. It goes into backups like one of
  PostgreSQL.
- The app gets `DATABASE_URL`, `DB_URL`, `MYSQL_*` and the `WORDPRESS_DB_*`
  names of the official WordPress image.

**Redis**

- New operations `cache.run`, `cache.status` and `cache.remove`: one container
  per app, `redis:8-alpine`, on the app's network as `redis`, with no port on
  the host.
- In memory only. Without a volume there is nothing to reserve, back up or
  convert. The panel says so where it is added.
- Redis may use three quarters of the memory limit. When full it drops only
  keys that have an expiry time, so a queue is never thinned out silently: a
  write fails instead.
- The password reaches Redis through standard input, so it is not in the list
  of processes. The app gets `REDIS_URL`, `REDIS_HOST`, `REDIS_PORT` and
  `REDIS_PASSWORD`.
- `cache_down` opens after three failed checks, like `database_down`.

## Decision

(Filled in when the status becomes `accepted`.)

## Consequences

- An idle MariaDB takes about 100 MiB, an idle Redis less than 10 MiB.
- Restarting Redis or the server empties it: queued jobs and sessions kept
  there are lost.
- A major version of MariaDB later needs a way to upgrade its files.
- Panel and helper must be updated together.
