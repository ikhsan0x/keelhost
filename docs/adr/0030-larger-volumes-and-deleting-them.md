# ADR-0030: Making volumes larger, and deleting them

- Status: proposed
- Date: 2026-12-26
- Decision maker: Kevin

## Context

A volume has a fixed size (ADR-0012), chosen before anyone knows how much an
app will store. When it is full, the app or its database stops writing, and
the panel had no answer. Deleting an app or a database keeps the volume on
purpose, but then only root on the server could give the space back.

The helper must not get mount rights for this. ADR-0012 leaves mounting to
`keelhost-volumes.service`, a oneshot that takes no input from the panel.

## Options

1. **Grow online, no shrinking.** ext4 can grow while it is mounted. The
   app and the database keep running.
2. **Grow and shrink offline.** Shrinking ext4 needs an unmounted
   filesystem, moves blocks around, and can lose everything if it is cut
   off. The app is down for as long as it takes.
3. **A new volume of the wanted size and a copy.** Works in both directions,
   but needs room for both, stops the app, and copies everything.

For deleting: a button that also stops and changes the app, or one that only
works once nothing uses the volume.

## Recommendation

Option 1, and deleting only what nothing uses.

- **Growing** (`volume.grow`, protocol v15). The helper takes the additional
  space with `fallocate` before the size of the image changes, with the same
  reserve as for a new volume. So a full disk refuses the request and changes
  nothing. Then it asks the service, which makes the loop device
  (`losetup -c`) and the filesystem (`resize2fs`) follow. The service reads
  the wanted size from the image, never from a request. Each step is checked
  on its own, so a growth that was cut off is finished the next time.
- **Smaller** is not offered. The runbook has the way through a backup.
- **The service** gets `CAP_SYS_RESOURCE`, which ext4 asks for before it
  grows, next to `CAP_SYS_ADMIN`. It answers through `.synced`, a file that
  only root can write, with what went wrong for which volume. So the panel
  shows the real reason and not only that time ran out.
- **Taking a volume off an app** is a setting, like its path: it applies on
  the next deploy and keeps the data.
- **Deleting** (`volume.destroy`) is refused while an app or a database is
  set up to use the volume (checked by the panel when it is asked, and again
  when the job runs) and while any container on the server mounts it,
  running or not (checked by the helper, whatever the panel says). It needs
  a recent second factor, and the owner types the name of the app. The panel
  says how much is in it and when a backup last held it.
- **The order.** The helper renames the image, the service unmounts volumes
  whose image has that name and nothing else, and only then is the file
  deleted. If something still has a file open, the kernel refuses to
  unmount, the image gets its name back, and nothing is lost.
- **Backups stay.** Deleting a volume deletes nothing in the bucket.

## Decision

(Filled in when the status becomes `accepted`.)

## Consequences

- A volume can never give space back without a backup and a restore.
- PostgreSQL learns how much room its log may take (`max_wal_size`) when it
  starts. After a growth it uses the new space at once for data, and for a
  larger log after its next start.
- A compromised panel can delete the volumes that no container uses, and
  could remove an app's containers first. Off-site backups are the defense,
  with a key that cannot delete (backups runbook).
- The service may do one thing more than before: grow filesystems. It still
  takes no names, sizes or paths from anyone.
- Panel, helper and the systemd unit must be updated together.
