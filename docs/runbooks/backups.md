# Runbook: backups and restore

Keelhost backs up its own state to an S3-compatible bucket with restic
(ADR-0011): the database (apps, domains, settings, users, audit log, sealed
secrets) and the master key, encrypted with a repository password you
choose. App images and app data volumes are **not** in the backup yet.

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
7 daily, 4 weekly, 6 monthly).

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
   Server addresses** if the IP changed, then redeploy each app (images and
   volumes are not restored).

## Not tested yet

- Real Cloudflare R2, AWS S3 and Backblaze B2 (tested with restic 0.16.4
  against a local S3 server).
- `keel restore --apply` with `systemd-creds` on a real server and a TPM.
