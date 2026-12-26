# Runbook: app databases

An app can have one database server of its own, PostgreSQL 18 (ADR-0019) or
MariaDB 12.3, and one Redis (ADR-0027). Only that app can reach them: at
`db:5432` or `db:3306`, and at `redis:6379`.

## Create one

1. Pick one under **New app**, or open the app's **Database** tab. Choose the
   engine, the size of its volume (you can make it
   larger later, not smaller) and the memory
   limit, and press **Create database**.
2. When it is running, press **Deploy**. From then on the app has
   `DATABASE_URL` and `DB_URL` (the same address), and:
   - PostgreSQL: `PGHOST`, `PGPORT`, `PGUSER`, `PGPASSWORD`, `PGDATABASE`;
   - MariaDB: `MYSQL_HOST`, `MYSQL_PORT`, `MYSQL_USER`, `MYSQL_PASSWORD`,
     `MYSQL_DATABASE`, and `WORDPRESS_DB_HOST`, `_USER`, `_PASSWORD`, `_NAME`.

   A variable you set yourself under one of these names wins.

Laravel finds it through `DB_URL`, and also needs `DB_CONNECTION=pgsql` or
`DB_CONNECTION=mariadb` in the Environment tab.

## Change the engine

Make and download a dump, remove the database, and create one with the other
engine. The two cannot read each other's dumps, so moving the data takes a
tool of the app. The old data stays in the volume, and the new database has
the same size.

## Look inside

On the server, as root:

PostgreSQL:

```sh
docker exec -it kh-db-<app> psql -U app
```

MariaDB:

```sh
docker exec -it kh-db-<app> sh -c 'MYSQL_PWD="$MARIADB_PASSWORD" exec mariadb --user=app app'
```

```sh
docker logs --tail 50 kh-db-<app>
```

## Update the database

**Save and restart** in the Database tab pulls the newest minor version of
PostgreSQL 18 or MariaDB 12.3. The app cannot reach the database for a few seconds.

## Dumps and backups

**Make a dump** writes a copy to the server, and **Download** fetches it. When
backups are set up, every backup makes a fresh dump of each database and
stores it off-site. If a database could not be dumped, the backup of the
rest still succeeds and a *Backup failed* alert names the database.

## Load a dump

This replaces what is in the database now. Stop the app first.

PostgreSQL:

```sh
docker exec -i kh-db-<app> pg_restore -U app -d app --clean --if-exists --no-owner < <app>.dump
```

MariaDB:

```sh
docker exec -i kh-db-<app> sh -c 'MYSQL_PWD="$MARIADB_PASSWORD" exec mariadb --user=app app' < <app>.sql
```

## After `keel restore` on a new server

`keel restore --apply` puts the dumps in
`/var/lib/keelhost/restored-databases-<time>/`. The databases themselves are
not there yet, so *Database not answering* alerts are expected. For each app:

1. Open the **Database** tab and press **Save and restart**. This creates an
   empty database with the same password.
2. Load the dump as above.
3. Deploy the app.

Delete the directory when every app works.

## It does not answer

- The Database tab shows the last line the server wrote; `docker logs` has
  the rest.
- **Volume full** ("No space left on device"): the server stops and starts
  over. Make the volume larger under **Size** in the Database tab. The
  database finds the new space by itself. Restarting PostgreSQL afterwards also lets
  its log use more of the space, which helps with many writes.
- **Out of memory**: raise the memory limit.
- **"password authentication failed"** after moving volumes by hand: the
  volume was made with another password. Set the panel's one again with
  `docker exec -it kh-db-<app> psql -U app -c "\password app"`, using the
  value of `PGPASSWORD` in the app's container.

## Redis

Add it in the **Database** tab and redeploy the app. It gets `REDIS_URL`,
`REDIS_HOST`, `REDIS_PORT` and `REDIS_PASSWORD`.

Redis holds everything in memory. A restart of Redis or of the server empties
it, and it is in no backup. When it is full it drops the keys with an expiry
time that were used longest ago; if there are none, writes fail with "OOM
command not allowed". Raise the memory limit then.

```sh
docker exec -it kh-cache-<app> redis-cli
```

## Delete the data for good

Removing a database keeps its volume. To delete the data as well, remove the
database first, then open the **Storage** page and press **Delete** next to
`<app> (database)`. Take a dump before you remove the database if you may
need the data: the panel does not back up a database's volume, only dumps of
a running database.
