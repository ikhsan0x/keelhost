# ADR-0012: App volumes with a fixed size

- Status: proposed
- Date: 2026-12-18
- Decision maker: Kevin

## Context

MVP P0 needs persistent data for apps (uploads, SQLite files) with a disk
quota per app, so one app cannot fill the server's disk and stop the panel
and every other app. Containers run under Docker's `userns-remap`
(`packaging/docker/daemon.json`), so container root is an unprivileged
host uid. The helper is the only root process the panel can talk to, and it
runs in a sandbox (`ProtectSystem=strict`, its own mount namespace). The
supported hosts are Debian 12 and Ubuntu 24.04, usually with one ext4 root
file system and no spare disk or LVM.

## Options

1. **Docker named volumes.** Simple, but no size limit on the default
   `local` driver with overlayfs; `--storage-opt size` needs XFS with
   project quotas.
2. **ext4/XFS project quotas on a directory per app.** Real quotas without
   images, but they need `prjquota` mount options on the root file system,
   which a stock VPS does not have and which needs a reboot to change.
3. **One ext4 image per app, loop-mounted.** Works on any host file system,
   the size is a hard limit enforced by the kernel, and the space is taken
   up front, so volumes can never overcommit the disk. Costs a loop device
   per app and space that is reserved even when empty.
4. **A separate disk or LVM thin pool.** Best performance, but most VPS
   plans have one disk and thin pools can overcommit.

## Recommendation

Option 3, one fixed-size ext4 image per app.

- **Layout.** `/var/lib/keelhost-volumes` (root, 0711) holds
  `images/<app>.img` (0600, in a 0700 directory) and `mnt/<app>`, where the
  image is mounted. Inside the image, `data/` is the directory the
  container sees. It belongs to the first uid and gid of Docker's
  `dockremap` range (container root) and has mode 01777, so any container
  user can write and only the owner of a file can delete it.
- **Creating.** `volume.ensure` (new helper operation, protocol v5) takes
  only the app name and a size of 64 MiB to 1 TiB. The helper derives every
  path. It allocates the whole image with `fallocate` and refuses when less
  than max(1 GiB, 5 % of the disk) would stay free, then runs `mkfs.ext4`
  with `-d` on a staging directory so `data/` is created inside the image
  with its owner and mode, without mounting anything. An existing image is
  kept; asking for another size is refused.
- **Mounting.** The helper never mounts. It runs in its own mount namespace,
  and giving it `CAP_SYS_ADMIN` would undo most of its sandbox. It writes
  `.sync` in the volume directory instead. `keelhost-volumes.path` watches
  that file and starts `keelhost-volumes.service`, a oneshot that runs
  `keelhost-helper mount-volumes` as root in the host's mount namespace,
  with only `CAP_SYS_ADMIN`. It mounts every regular, root-owned
  `images/<valid app>.img` that is not mounted yet with
  `loop,nosuid,nodev,noexec,noatime`. The same unit runs at boot before
  Docker. The helper sees the new mount through mount propagation and waits
  up to 30 s for it, checking the mount table and that the loop device is
  backed by that very image.
- **Binding.** `RunApp` gets an optional absolute mount path (not `/`,
  `/proc`, `/sys`, `/dev`, `/tmp`, `/etc`, `/etc/hosts`, `/etc/hostname`,
  `/etc/resolv.conf` or below the reserved trees). The helper binds
  `mnt/<app>/data` there as the container's only mount (`rprivate`,
  non-recursive), and only while the app's own image is mounted. After
  start it checks the container's mounts: exactly that bind, nothing else
  apart from Docker's own anonymous volumes for an image's `VOLUME` lines,
  which are outside the quota (a residual risk noted below).
- **Panel.** An app stores its volume (path and size). A deploy calls
  `volume.ensure` after the image is ready and before the container runs, so
  a volume that cannot be made stops the deploy before the old container is
  touched. The monitor reads usage once a minute with `volume.list`
  (statvfs of each mounted volume), stores it in `metrics.db`, and opens
  the `volume_full` alert at 90 %. The size cannot change yet.
- **Deleting an app** keeps its volume and data. A new app with the same
  slug finds it again; the panel then requires the same size. Removing a
  volume is a manual step in the runbook for now, on purpose: it destroys
  data and needs no button yet.

## Decision

(Filled in when the status becomes `accepted`.)

## Consequences

- Space is reserved when a volume is created, used or not. That is the
  point: free disk space shown to the panel is real.
- Each app with a volume uses one loop device (the kernel default allows
  many; `loop` is loaded at boot by the installer).
- Growing or shrinking a volume, deleting it from the panel and backing it
  up are not done yet. Backups (ADR-0011) still cover only the panel's own
  state.
- Docker anonymous volumes from an image's `VOLUME` lines still live in
  Docker's data root without a limit. Refusing such images would break many
  common images; a later change can mount the app's volume over them.
- Loop devices on an image file are slower than a raw disk for heavy
  writes. Databases with heavy load belong on managed services or a later
  "database" feature.
- `mount-volumes` is a second entry point into the helper binary. It takes
  no input from the panel: only the volume directory from the unit file.
