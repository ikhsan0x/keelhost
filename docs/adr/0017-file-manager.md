# ADR-0017: File manager for an app's volume

- Status: proposed
- Date: 2026-12-21
- Decision maker: Kevin

## Context

Changing a file an app keeps, such as a configuration file or an upload,
needed SSH and root. Other panels have a file manager. A file manager for
the whole server would let a compromised panel read `/etc/shadow` or write
a systemd unit, and `CLAUDE.md` forbids free-form paths.

## Options

1. **The whole server, with a deny list.** One missed path gives away root.
2. **A shell or `docker cp` in the container.** Runs commands, does not work
   on images without a shell, and follows links the app made.
3. **Only the app's volume, through typed helper operations.** Everything
   else in a container is lost on a deploy anyway.

## Recommendation

Option 3.

- **Operations** (protocol v7): `volume.list_dir`, `read_file`,
  `write_file`, `make_dir`, `rename`, `remove`. A request names the app and
  a `VolumePath`: relative, no `.` or `..`, no control characters or
  text-direction marks, at most 1024 bytes and 32 levels.
- **Opening.** The helper checks that the app's own image is mounted, opens
  its `data/` directory and resolves every path from there with `openat2`
  and `RESOLVE_BENEATH`, `NO_SYMLINKS`, `NO_MAGICLINKS` and `NO_XDEV`. A
  link the app plants is listed but never followed.
- **Upload.** A frame holds 64 KiB, so the panel leaves the file in
  `/var/lib/keelhost/uploads/<n>.bin` and sends only the number, as builds
  do. The helper copies it to a temporary name and renames it, so the app
  never sees half a file. At most 100 MiB per file, two uploads at once.
- **Download.** In pieces of 28 KiB, each with the file's version. If the
  app changes the file meanwhile, the download breaks off. Files are always
  sent as attachments and never shown by the browser in the panel's origin.
- **Editor.** UTF-8 text up to 1 MiB. Saving names the version that was
  opened, so it never undoes a change by the app.
- **Owner.** A new file or folder belongs to the owner of the folder it is
  in, a replaced file keeps its owner and mode without set-id bits.
- **Access.** Listing and reading need a session, every change also needs a
  recent second factor. Reading contents and every change are in the audit
  log, a change before it runs, so a failed attempt is listed too.

## Decision

(Filled in when the status becomes `accepted`.)

## Consequences

- A compromised panel can read and change the data of every app with a
  volume. Before, it could only do so by deploying a container on it.
- Nothing outside a volume can be reached. An app without a volume has no
  files to show.
- An app that runs as another user than the owner of a folder may not be
  able to change files the panel puts there; it can read them.
- Replacing a file gives it a new inode. An app that keeps the old file
  open sees the old contents until it opens the file again.
- Extended attributes and ACLs of a replaced file are lost.
- Removing a folder stops after 60 seconds or 64 levels; removing it again
  goes on. Folders cannot be uploaded or downloaded as a whole.
- A folder with more than 20,000 entries is shown in part, and entries whose
  names are not valid paths are left out. The page says so in both cases.
- Panel and helper must be updated together, including the helper's unit
  file (`--upload-dir`).
