# Runbook: app volumes and images

An app can have one volume: a directory that keeps its data across deploys,
with a fixed size (ADR-0012). Keelhost stores each volume as an ext4 image
under `/var/lib/keelhost-volumes` and mounts it with a loop device. The size
is a hard limit: when it is full, the app gets "No space left on device",
and the rest of the server keeps working.

## Add a volume to an app

1. Open the app and fill in **Volume**: the path inside the container (for
   example `/data`) and the size in MiB (64 MiB to 1 TiB). Or tick
   **Volume** when you create the app.
2. Deploy. The deploy creates the volume first (the space is taken from the
   disk right away), waits for it to be mounted, then starts the container
   with the volume at that path.

The panel refuses a volume when less than 1 GiB, or 5 % of the disk if that
is more, would stay free afterwards.

Changing the path is allowed and applies on the next deploy; the data stays.

## Make a volume larger

Open the app's **Storage** tab (or **Database** tab for the database), type
the new size under **Size** and press **Make larger**. The app keeps running.
The space is taken from the server's disk right away, and the panel refuses
when too little would stay free, as for a new volume.

If it fails, the volume keeps working with the size it had, or already has
the new one. Press the button again: it goes on where it stopped.

## Make a volume smaller

There is no button for this: rewriting a filesystem in place can lose
everything if it is cut off. The way through a backup is safe, but the app
starts without its files in between:

1. Make a backup and check on the **Backups** page that it holds this app's
   files. Stop the app first if they must not change any more.
2. **Storage** tab, **Remove from app**, then **Redeploy**.
3. **Storage** page, **Delete** next to the volume.
4. **Storage** tab, add a volume with the same path and the smaller size,
   then **Redeploy**.
5. **Backups** page: restore the app's files.

For a database, use a dump instead ([databases runbook](databases.md)).

Files on a volume can be read and written by any user in the container, but
cannot be run as programs (`noexec`), and device files and set-uid bits on
it do nothing.

## Change files on a volume

The **Files** tab of an app shows its volume: upload (up to 100 MiB per
file), download, edit text files up to 1 MiB, rename, move and delete. The
app sees a change at once, but may need a restart to read a configuration
file again. Links are shown but not followed.

Click a text file's name to edit it in a dialog. Use the arrow beside it
to open the full editor in a new browser tab. Both editors use
CodeMirror 6 with line numbers, syntax highlighting based on the filename,
word wrap and **Find & replace**. Press Ctrl+S or Cmd+S to save manually.
The full editor keeps up to ten files open with separate undo histories.
Use the Explorer to browse folders. Its search covers loaded folders.
**Save all** writes changed files in order and reports each result. A version
conflict stops the remaining writes. Earlier saves stay on the server.

**Compare changes** shows edits since the last save. If the server rejects a
stale version, compare with the current server file, reload to discard local
edits, or use **Save as** to switch to a new path and leave the original
untouched. Unsaved tabs are held in memory and are lost on refresh. Only
editor preferences persist locally. Optional formatting on save runs when
you explicitly save a supported file.

New files belong to the owner of the folder they are in. If the app runs as
another user and must change an uploaded file, put it in a folder that the
app made itself, or change the owner on the server.

"The volume is not mounted": deploy once if the volume is new, otherwise
see below.

## Check a volume

- In the panel: the **Storage** page lists every volume with its usage, and the
  **Alerts** page shows *Volume almost full* at 90 %.
- On the server:

  ```sh
  findmnt -t ext4 | grep keelhost-volumes
  df -h /var/lib/keelhost-volumes/mnt/<app>
  systemctl status keelhost-volumes.service keelhost-volumes.path
  ```

## A deploy or a change of size fails with "it did not answer"

The helper prepared the volume, but `keelhost-volumes.service` did not mount
or enlarge it. When the service itself reports what went wrong, the panel
shows that instead.

```sh
journalctl -u keelhost-volumes.service -n 50
systemctl start keelhost-volumes.service
```

Common causes: the `loop` module is not loaded (`modprobe loop`), or a
file in `/var/lib/keelhost-volumes/images` that Keelhost did not make (the
service names it and refuses it). Then deploy again. "Permission denied to
resize filesystem" means that the unit is older than the helper: it needs
`CAP_SYS_RESOURCE`. Run the installer again.

After a reboot the same service mounts every volume before Docker starts.

## Delete an app, keep or remove its data

Deleting an app keeps its volume. A new app with the same name gets the
same data back (it must ask for the same size). The **Storage** page
lists every volume, also those whose app was deleted.

To remove a volume for good, press **Delete** next to it and type the name of
the app. **This destroys the data.** The dialog says when a backup last held
it. Backups in the bucket stay, but a volume can only be restored into an app
with that name.

The button is there only when no app is set up to use the volume. To delete
the volume of an app that stays, first press **Remove from app** in its
Storage tab and redeploy it, so that the running container lets go of it. For
the volume of a database, remove the database first.

"is still mounted, so it was not deleted": something on the server has a file
in it open. `fuser -vm /var/lib/keelhost-volumes/mnt/<app>` names it. Nothing
is lost; end that program and delete again.

## Old images

Every deploy leaves a container image that you can roll back to. After each
deploy the panel removes the ones that no app needs any more: it keeps the
running version and the last 5 different ones before it, for each app. The
**Storage** page shows how many images there are and what they take, has the
number to keep, and removes the old ones at once with **Remove old images**.

- A version that was built on the server can no longer be rolled back to once
  its image is gone. One from a registry can, as long as the registry has it.
- Images that any container uses stay, and so do images with a name that
  Keelhost did not give or pull. Images without a name go, as with
  `docker image prune`. Give one a tag to keep it.

## Copy the data out

Every backup includes the volumes, and the **Backups** page puts them back
([backups runbook](backups.md)). To copy one by hand, stop the app first,
then:

```sh
tar -C /var/lib/keelhost-volumes/mnt/<app>/data -czf /root/<app>-data.tar.gz .
```

## Uninstall

`install.sh --uninstall --purge` asks separately before it deletes the
volumes, and never deletes them with `--yes` alone.

## Tested so far

- Real `mkfs.ext4` and loop mount as root, with Docker 29.10.1 both without
  and with `userns-remap: default`: the container writes to the volume,
  stops with "No space left on device" at its size, cannot run a file from
  it, and `data/` belongs to `dockremap`'s first uid
  (`tests/integration/helper_docker.rs`, ignored by default).
- Making a volume larger while a program writes to it, a check of the
  filesystem afterwards, and deleting it, also while a file in it is open
  (`tests/integration/volume_disk.rs`, ignored by default). Run in a virtual
  machine with Ubuntu 24.04's kernel 6.8 and systemd 255, with the real
  `keelhost-volumes` units and the test inside the helper's own sandbox. This
  also covers the path unit starting the service, and mounts reaching the
  helper.
- Removing images with Docker 29.10 and `userns-remap`: what a container
  uses, what the panel keeps and what someone else named stays.
- `keelhost-helper mount-volumes` by hand: mounts, does nothing the second
  time, refuses a symlinked image.

## Not tested yet

- Making larger and deleting on a real server, from the panel. The Vultr test
  has steps for both and for the images; they have not run yet.
- Making the volume of a busy PostgreSQL larger.
- Volumes of 100 GiB and more, and Debian 12 (kernel 6.1, e2fsprogs 1.47.0).
