# Runbook: app databases

An app can have one PostgreSQL 18 server of its own (ADR-0019). Only that app
can reach it, at `db:5432`.

## Create one

1. Open the app's **Database** tab, choose the size of its volume (you
   can make it larger later, not smaller) and the memory limit, and press **Create database**.
2. When it is running, press **Redeploy**. From then on the app has
   `DATABASE_URL`, `DB_URL` (the same address), `PGHOST`, `PGPORT`, `PGUSER`, `PGPASSWORD` and
   `PGDATABASE`. A variable you set yourself under one of these names wins.

Laravel finds it through `DB_URL`, and also needs `DB_CONNECTION=pgsql` in
the Environment tab.

## Look inside

On the server, as root:

```sh
docker exec -it kh-db-<app> psql -U app
```

```sh
docker logs --tail 50 kh-db-<app>
```

## Update PostgreSQL

**Save and restart** in the Database tab pulls the newest minor version of
PostgreSQL 18. The app cannot reach the database for a few seconds.

## Dumps and backups

**Make a dump** writes a copy to the server, and **Download** fetches it. When
backups are set up, every backup makes a fresh dump of each database and
stores it off-site. If a database could not be dumped, the backup of the
rest still succeeds and a *Backup failed* alert names the database.

## Load a dump

This replaces what is in the database now. Stop the app first.

```sh
docker exec -i kh-db-<app> pg_restore -U app -d app --clean --if-exists --no-owner < <app>.dump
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

- The Database tab shows the last line PostgreSQL wrote; `docker logs` has
  the rest.
- **Volume full** ("No space left on device"): PostgreSQL stops and starts
  over. Make the volume larger under **Size** in the Database tab. The
  database finds the new space by itself. Restarting it afterwards also lets
  its log use more of the space, which helps with many writes.
- **Out of memory**: raise the memory limit.
- **"password authentication failed"** after moving volumes by hand: the
  volume was made with another password. Set the panel's one again with
  `docker exec -it kh-db-<app> psql -U app -c "\password app"`, using the
  value of `PGPASSWORD` in the app's container.

## Delete the data for good

Removing a database keeps its volume. To delete the data as well, remove the
database first, then open the **Storage** page and press **Delete** next to
`<app> (database)`. Take a dump before you remove the database if you may
need the data: the panel does not back up a database's volume, only dumps of
a running database.
