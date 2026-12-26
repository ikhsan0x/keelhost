# Runbook: app volumes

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
Changing the size is not supported yet.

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

- In the panel: the **Volumes** page lists every volume with its usage, and the **Alerts** page shows
  *Volume almost full* at 90 %.
- On the server:

  ```sh
  findmnt -t ext4 | grep keelhost-volumes
  df -h /var/lib/keelhost-volumes/mnt/<app>
  systemctl status keelhost-volumes.service keelhost-volumes.path
  ```

## A deploy fails with "was not mounted within 30 s"

The helper created the volume but `keelhost-volumes.service` did not mount
it.

```sh
journalctl -u keelhost-volumes.service -n 50
systemctl start keelhost-volumes.service
```

Common causes: the `loop` module is not loaded (`modprobe loop`), or a
file in `/var/lib/keelhost-volumes/images` that Keelhost did not make (the
service names it and refuses it). Then deploy again.

After a reboot the same service mounts every volume before Docker starts.

## Delete an app, keep or remove its data

Deleting an app keeps its volume. A new app with the same name gets the
same data back (it must ask for the same size). The **Volumes** page
lists every volume, also those whose app was deleted.

To remove a volume for good, after its app is deleted:

```sh
app=<app name>
umount /var/lib/keelhost-volumes/mnt/$app
rm /var/lib/keelhost-volumes/images/$app.img
rmdir /var/lib/keelhost-volumes/mnt/$app
```

This destroys the data; take a copy first if you may need it.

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
- `keelhost-helper mount-volumes` by hand: mounts, does nothing the second
  time, refuses a symlinked image.

## Not tested yet

- The systemd units on a real host: `keelhost-volumes.path` starting the
  service, the mount reaching the helper's own mount namespace, and the
  order against Docker at boot.
- A full install on a VPS and the web pages in a browser.
