# Runbook: backups and restore

Keelhost backs up to an S3-compatible bucket with restic, encrypted with a
repository password you choose:

- its own state (ADR-0011): the database with apps, domains, settings,
  users, audit log and sealed secrets, and the master key;
- a dump of each app's database (ADR-0019);
- the files in each app's volume (ADR-0023), one snapshot per app.

App images are **not** in the backup. A deploy pulls or builds them again.

## Set up

1. Create a bucket that only Keelhost writes to, and an access key limited
   to that bucket.
   - **Cloudflare R2:** endpoint `https://<account-id>.r2.cloudflarestorage.com`,
     region `auto`. Create an R2 API token with *Object Read & Write* for
     this one bucket.
   - **AWS S3:** endpoint `https://s3.<region>.amazonaws.com`, region the
     bucket's region. An IAM policy with `s3:ListBucket` on the bucket and
     `s3:GetObject`, `s3:PutObject`, `s3:DeleteObject` on `bucket/*`.
   - **Backblaze B2, Wasabi, MinIO:** their S3 endpoint (`https://` on a
     public host name). IP addresses and private hosts are refused.
2. Pick a prefix per server (for example `vps-1`), so two servers never
   share one repository.
3. Pick a repository password of at least 16 characters and **store it
   outside this server** (a password manager). Without it no backup can be
   restored, and Keelhost never shows it again.
4. In the panel, open **Backups**, fill in the form and save. This needs a
   recent second factor. Keelhost runs `restic init`, or opens the existing
   repository if one is already there (then the password must match).
5. Press **Back up now** once and check that the run succeeds. Then turn on
   the daily schedule.

The schedule backs up once every 24 hours and retries an hour after a
failure. After each successful backup old snapshots are pruned (default:
7 daily, 4 weekly, 6 monthly, counted for the panel and for each app
separately).

## The files of apps

Every volume on the server is included, without a setting per app. **Recent
runs** shows for each run how many apps were saved; open the entry for the
size and for what went wrong.

- An app with up to 2 GiB of files is paused while they are copied, for 20
  seconds at most. Requests wait during that time. The copy holds one
  moment, so SQLite files in it are usable.
- A larger volume is copied while the app runs, and so is any volume when
  the server's disk has no room for the copy. The entry then says "copied
  while the app was running". A file that changed during the copy can be
  inconsistent. For an SQLite file in a large volume, have a scheduled task
  write a copy with `sqlite3 app.db ".backup copy.db"` before the backup.
- Named pipes, sockets and devices are skipped. Files that could not be read
  are named in the entry and in the alert.
- The files and the database of one app are saved minutes apart.

## Restore the files of an app

1. Open **Backups → App files in the bucket** and press **List app files**.
2. Pick the app and the time, and press **Restore**. This needs a recent
   second factor.
3. The app stops, gets the files of that time and starts again if it ran
   before. What it wrote to the volume since then is lost. The database is
   not touched: restore its dump separately if you need the same time
   ([databases runbook](databases.md)).

The current files stay on the volume until the backup is completely
downloaded, so for a moment the volume holds both. If it has no room for
that, the restore fails with "No space left on device" and the app goes on
with its old files. Then restore again with **Delete the current files
first**. If a restore with that option fails, the volume is empty and the
app stays stopped: restore again, then start the app.

No backup runs during a restore, and no restore during a backup.

Without the panel, any computer with restic can read the files. The archive
is an ordinary tar file:

```bash
restic snapshots --tag keelhost-volume
restic dump <snapshot> /<app>.tar | tar -tv
```

## When a backup fails

The run shows restic's last lines in **Backups → Recent runs**, the
`Backup failed` alert opens (and goes to the alert webhook), and the audit
log gets `backup.failed`. Common causes:

- **"wrong repository password"**: the repository in that bucket/prefix was
  made with another password. Use a new prefix or the old password.
- **"resolves to a private or reserved address"**: the endpoint's DNS points
  at a private address. Backups only go to public endpoints.
- **Access denied / 403 in the output**: the key lacks one of the
  permissions above, or is for another bucket.
- **"restic is not installed at /usr/bin/restic"**: `apt install restic`.
- **"The last backup is not complete"**: the panel's own data is safe, but
  the named database or app is missing. "its volume is not mounted": see the
  [volumes runbook](volumes.md).
- **An app hangs after a backup was cut off**: the helper resumes paused
  apps when it starts, but a version from before app files were in the
  backups does not (after `keel update rollback`). Look with
  `docker ps --filter status=paused`, then `docker unpause <name>`.

## Protect the backups from a compromised server

The panel's key can delete snapshots, so an attacker who owns the server
can too. To keep history safe from that, use one of:

- **Object lock / retention** on the bucket, where the provider offers it,
  longer than your retention window.
- **A second copy** made from another machine with a different key (for
  example `rclone sync` or `restic copy` into another bucket).

## Restore onto a new server

Restore is done over SSH, as root, with the panel stopped. It replaces
every account, setting and secret with the ones from the backup.

1. Install Keelhost on the new server with the installer, but do not finish
   the setup page.
2. Put the repository details in a root-only file, then load it:

   ```bash
   install -m 0600 /dev/null /root/keelhost-backup.env
   editor /root/keelhost-backup.env
   ```

   ```bash
   KEELHOST_BACKUP_ENDPOINT=https://<account-id>.r2.cloudflarestorage.com
   KEELHOST_BACKUP_BUCKET=kh-backups
   KEELHOST_BACKUP_PREFIX=vps-1
   KEELHOST_BACKUP_REGION=auto
   KEELHOST_BACKUP_ACCESS_KEY_ID=...
   KEELHOST_BACKUP_SECRET_ACCESS_KEY=...
   KEELHOST_BACKUP_PASSWORD=...
   ```

3. List the snapshots and check the one you want, without changing
   anything:

   ```bash
   set -a; . /root/keelhost-backup.env; set +a
   keel snapshots
   keel restore latest        # or a snapshot id from the list
   ```

   `keel restore` without `--apply` downloads the snapshot and checks it:
   the manifest, that the master key matches, the database's integrity, and
   that the key opens the stored repository password.
4. Stop the panel and apply:

   ```bash
   systemctl stop keelhost
   keel restore latest --apply
   systemctl start keelhost
   shred -u /root/keelhost-backup.env
   ```

   The previous `state.db`, its WAL files and `/etc/keelhost/master-key.cred`
   are kept as `*.before-restore-<time>`. Delete them once the panel works.
5. Sign in with the old account and second factor. Update **Settings →
   Server addresses** if the IP changed. API tokens are not restored: make new
   ones for your scripts ([api.md](api.md)).
6. For each app with a volume, restore its files on the **Backups** page as
   described above. This creates the volume. Do it before the first deploy,
   or the app starts with an empty one.
7. Deploy each app. Images are not in the backup.

## Not tested yet

- Real Cloudflare R2, AWS S3 and Backblaze B2 (tested with restic 0.16.4
  against a local S3 server).
- `keel restore --apply` with `systemd-creds` on a real server and a TPM.
- The files of apps in a bucket on the internet. Tested so far: from the
  files through the helper, the panel and restic 0.16.4 into a local S3
  server and back; and, apart from that, a real ext4 volume with Docker and
  `userns-remap` while its app writes.
- Large volumes: how long a backup of 10 GiB or more takes. For 512 MiB of
  new files restic used up to 243 MiB of memory, and 62 MiB when nothing had
  changed. Not tried on a server with 1 GB.
- restic 0.14 (Debian 12) with the files of apps.
