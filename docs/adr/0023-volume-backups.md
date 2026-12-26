# ADR-0023: App volumes in backups

- Status: proposed
- Date: 2026-12-26
- Decision maker: Kevin

## Context

A backup holds the panel's state and a dump of every database (ADR-0011,
ADR-0019), but not the files that apps keep in their volumes (ADR-0012). A
lost server meant lost uploads and SQLite files. The panel runs restic and
holds the bucket's key, but it cannot read a volume: the files belong to the
containers' users. The helper can, but it should hold neither the key nor a
large third-party program.

## Options

1. **The helper runs restic.** Direct, but it puts the S3 key, TLS and
   restic in the root process.
2. **Let the panel read volumes** (a group or an ACL). The files' modes
   belong to the app, and a hole in the panel could then read and change
   every file without the helper noticing.
3. **The helper writes an archive to the disk**, the panel uploads it. Needs
   as much free disk space as the volume uses, again and again.
4. **The helper streams the volume to the panel, which passes it to restic.**

## Recommendation

Option 4.

- **Helper** (protocol v14): `volume.export` and `volume.import`. A request
  names the app and nothing else that could be a path. The data follows on
  the same connection in chunks of at most 64 KiB, and a final answer says
  whether it is complete (`kh_protocol::stream`). One transfer at a time.
- **Format.** A tar archive that GNU tar reads, written and read by the
  helper itself. It keeps modes, owners (relative to the container's range,
  so they fit another server), times to the second, links, hard links and
  holes. Sockets, pipes and devices are not data and are skipped. A file
  that cannot be read is counted and named in the panel.
- **One moment in time.** If the app runs and its volume uses at most 2 GiB,
  the helper pauses the app's containers, copies the volume to a nameless
  file on the server's disk and lets them go on, after 20 seconds at the
  latest. What is copied is what a power cut would leave, which SQLite and
  similar formats recover from. A larger volume, a full disk or a copy that
  takes too long gives a copy made while the app runs, and the panel says
  so. A helper that crashed in between resumes the containers when it
  starts.
- **restic.** After the panel's own snapshot, one more per volume, with the
  tag `keelhost-volume` and the path `/<app>.tar`, so each volume has its own
  history and retention. restic takes the end of its input for the end of
  the volume; so the panel closes it only after the helper confirmed the
  archive, and kills restic otherwise. An archive that lost its end anyway
  is refused when it is restored. Before a backup the panel removes the
  locks of restic processes that no longer exist.
- **Failures.** A volume that fails costs only itself. The run still counts,
  the panel shows which app is missing and why, and the backup alert opens.
- **Restore** from the panel, per app, with a recent second factor. A job
  checks that the bucket has that snapshot, stops the app, replaces the
  files and starts the app again. The new files are unpacked next to the old
  ones on the volume and change places with them in one step, only when the
  archive turned out to be complete. For a volume without room for both, the
  owner can have the old files deleted first; if that restore fails, the app
  stays stopped.
- **While a volume is replaced** the helper refuses to start the app, run its
  tasks or open its files.
- **Long jobs.** A restore can take hours, so the job engine runs it next to
  the other jobs. If the panel stops, the job starts again from the
  beginning.

## Decision

(Filled in when the status becomes `accepted`.)

## Consequences

- The first backup after the update uploads every volume, and the bucket
  grows by what the apps change each day. There is no switch per app yet.
- Every volume is read in full on every backup. restic uploads only what
  changed.
- A paused app does not answer for the seconds the copy takes. Requests
  wait; they are not refused.
- Volumes of deleted apps are backed up too, for as long as they exist, and
  their snapshots stay in the bucket.
- An app's files and its database are saved minutes apart, so a row can
  point at a file that is newer than the copy, or the other way round.
- Set-id bits are not restored. Volumes are mounted `nosuid` anyway.
- On a new server the panel comes back first (`keel restore`), then the
  files of each app from the Backups page, then a deploy. The page cannot
  restore into an app of another name.
- A compromised panel can read and replace every app's files. The file
  manager (ADR-0017) already allows that.
- Panel and helper must be updated together.
