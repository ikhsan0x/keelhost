# ADR-0011: Off-site backups with restic

- Status: proposed
- Date: 2026-12-17
- Decision maker: Kevin

## Context

MVP P0 needs off-site backups to S3-compatible storage (AWS S3,
Cloudflare R2, Backblaze B2, Wasabi, MinIO) and a way to restore them on a
new server after the old one is lost. The panel runs as an unprivileged
user (ADR-0001). Its state is one SQLite database (`state.db`) holding apps,
settings, users and the audit log, with every secret sealed by the master
key (ADR-0009). The master key lives in a systemd credential that may be
bound to the old server's TPM, so a database copy alone cannot be
decrypted anywhere else.

## Options

1. **The helper runs the backup.** Root can read everything, including
   volumes, but puts S3 credentials, TLS and a large third-party program in
   the root process.
2. **The panel runs restic.** restic is packaged in Debian and Ubuntu,
   encrypts and deduplicates client-side, speaks S3, and has a stable JSON
   output. The panel already owns `state.db` and holds the master key.
3. **Our own uploader (tar + age + S3 client).** Small and fully ours, but
   no deduplication or pruning, and much more code to get right.
4. **`sqlite3 .backup` to a local file only.** Not off-site.

## Recommendation

Option 2, the panel runs restic. No new helper operation.

- **What is backed up.** A consistent copy of `state.db` (`VACUUM INTO`),
  the master key (hex, 0600) and a `manifest.json` (format, Keelhost
  version, time, key id). They are staged in
  `state_dir/backup-staging/panel` (0700) and removed after every run,
  also on failure. The master key is in the snapshot on purpose: without
  it a new server cannot open the TOTP seeds and secrets. The snapshot is
  encrypted by restic with the repository password, so the bucket alone
  does not reveal it.
- **Not yet backed up.** `metrics.db` (can be rebuilt), Git checkouts and
  builds (rebuilt by redeploying), images (pulled or rebuilt) and app data
  volumes. (Update: ADR-0021 adds the volumes, ADR-0019 database dumps.)
- **Target.** `https://` endpoint on a public DNS name (no IP literals, no
  credentials or path), bucket, optional prefix and region, access key id.
  The secret access key and the repository password are sealed with the
  master key; neither is ever returned by the API. Setting or removing the
  target needs a recent second factor (`High`).
- **Checking.** Saving a target runs `restic init`; if the repository exists
  it runs `restic cat config` to prove the password, and only then stores
  anything. The password must be 16 to 256 characters.
- **Network.** restic gets a cleared environment and reaches S3 only through
  a loopback CONNECT proxy that the panel starts for each command. The
  proxy accepts only the endpoint's `host:port` and connects to an address
  the panel resolved and checked to be public, the same pinning as Git
  clones (ADR-0010). DNS cannot be switched to an internal address in
  between, and restic cannot be pointed anywhere else.
- **Schedule.** Optional, once a day: a run is due when the last success is
  24 hours old; after a failure it waits an hour. One run at a time.
  Snapshots carry `--host keelhost --tag keelhost-panel`. After a successful
  backup, `restic forget --prune` keeps 7 daily, 4 weekly and 6 monthly
  snapshots by default (changeable).
- **Failures.** A failed run is stored with restic's last lines of output,
  opens the `backup_failed` alert (which goes to the alert webhook) and is
  written to the audit log as `backup.failed`; a success resolves it.
- **Restore.** Offline, on the server, with `keel restore` as root while the
  panel is stopped. It downloads the snapshot into a private directory,
  checks the manifest, that the master key matches its id, the database's
  integrity, and that the key opens the sealed repository password. Only
  with `--apply` does it seal the restored key with `systemd-creds` on this
  server, move the current `state.db`, its WAL files and `master-key.cred`
  aside (`*.before-restore-<time>`) and install the restored database with
  the state directory's owner and mode 0600.

## Decision

(Filled in when the status becomes `accepted`.)

## Consequences

- Anyone with the repository password and bucket access can read the master
  key and therefore every stored secret. The password must be kept off the
  server (a password manager) and must not be reused.
- A compromised panel can read the S3 credentials and delete snapshots.
  Object-lock or an append-only key (bucket policies that deny deletes) is
  the defense and is described in the runbook, but not configured by
  Keelhost.
- Restoring the panel is not available from the web UI; it needs SSH and
  root. That is deliberate: a restore replaces every account and secret.
- After a restore, apps must be redeployed; their images are not in the
  backup. (Update: the files of apps are, see ADR-0021.)
- restic 0.14 (Debian 12) and 0.16 (Ubuntu 24.04) are supported; only
  commands present in 0.14 are used.
