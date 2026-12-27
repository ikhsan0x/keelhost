# Threat model: keelhost-helper (phase 0)

Design assumption: at some point an attacker gains code execution in an app,
or compromises the `keelhost` panel process. The root helper must still be an
independent second control.

## Trust boundaries

```text
browser ──HTTPS──> keelhost (non-root) ──/run/keelhost/helper.sock──> keelhost-helper (root)
                                                                        │
                                                /run/caddy/admin.sock <─┘ (0600, caddy/root only)
app container ──(no access to /run/keelhost, not mounted)
```

## Threats and controls

| Threat | Control in the spike | Status |
| --- | --- | --- |
| Another local process sends commands to the helper | `SO_PEERCRED` + UID allowlist; socket 0660 group `keelhost`, bound in a private 0700 directory and renamed into place with its final mode | Done + tests |
| Compromised panel sends malicious arguments (0.0.0.0, metadata IP, path, shell) | Validated types in `kh-protocol`; no free-form address/path/command fields; helper invariants; dial target derived by the helper | Done + tests |
| Compromised panel hijacks another app's domain | Host conflict check against all routes before apply | Done + tests |
| Compromised panel overwrites routes not owned by Keelhost | Route id derived by the helper with the `kh-route-` prefix | Done + tests |
| Compromised panel publishes itself through `caddy.set_public_api` | The only argument is a host name; methods, paths and port are constants; a name of an app is refused; app routes cannot lead to 8470 or 8471 ([public address](public-api.md)) | Done + tests |
| Malformed/huge message crashes the helper or causes OOM | 64 KiB frame limit checked before allocation, `deny_unknown_fields`, `forbid(unsafe_code)`, proptest + 2 fuzz targets | Done; fuzzing not run for long yet |
| Slow peer blocks the helper | 5 s I/O timeout, max. 32 requests per connection | Done |
| Caddy admin API reached from a container/another process | Admin only on a 0600 Unix socket | Tested on Caddy 2.11.9: other users rejected |
| Malicious/malformed Caddy response | Small HTTP parser with a 1 MiB limit, fuzz target | Done |
| Compromised panel forges approval of a destructive operation | Passkey assertion over the operation hash, verified by the helper | Not yet (phase 4) |
| Compromised panel reads other containers' stats through `docker.stats` | The operation takes no arguments; the helper lists only containers with the `keelhost.managed` label and returns at most 128 samples, no names, env or labels | Done + tests (fake Docker only) |
| Compromised panel builds from a root-owned file (`/etc/shadow`) via `docker.build_image` | Request has no path; the helper derives `<build dir>/<app>/<build>.tar`, opens it with `openat2` (no symlinks or magic links) and checks owner, file type, link count and size on the open file | Done + tests (fake Docker only) |
| Compromised panel builds with host networking, build args or a remote context | Fixed `/build` query: the app's own network, no `buildargs`, `remote`, `extrahosts` or `target`; memory, swap and CPU capped | Done + tests (fake Docker only) |
| One app runs another app's build, or a pulled image poses as a build | Built names live under `keelhost.invalid/<app>`; `run_app` refuses another app's repository, `pull_image` refuses the namespace, run checks the container's image ID | Done + tests (fake Docker only) |
| Repository makes the panel clone from an internal address (SSRF) | https only, public DNS names only, every resolved address must be public, Git pinned to the checked address, no redirects, no other protocols | Done + tests (local `file://` repos and unit tests; a real public https host in the Vultr run) |
| A repository token leaks through the process list, a file, a log or the UI | Sealed with the master key; Git gets it in the environment of the one network call, never on the command line or on disk; the API returns only host and date; Git's output is redacted before it is shown or stored; the helper never sees it | Done + tests (real Git against a local host over HTTP and HTTPS; the checkout and build context are searched for it) |
| Someone who may edit an app sends its token to their own server | The token is sealed for one app and one `host:port`; pointing the app at another host finds none and deletes the old one; no redirects; Git sends it only to the exact repository URL | Done + tests |
| Repository abuses Git (hooks, submodules, LFS, config) | Cleared env, no system/global config, `core.hooksPath=/dev/null`, no submodules, LFS smudge off, `fsckObjects`, depth 1, time limit | Done + tests (local repos) |
| Repository smuggles files out of the checkout (symlinks) | The tar writer skips symlinks and special files and never follows them; the Dockerfile is read without following symlinks | Done + tests |
| Repository gets its own instructions into a Dockerfile that Keelhost writes (a script, version, folder or package name with a line break or `$`) | Shell text is fixed in the code; versions are parsed into numbers; folders are checked paths; all else is written as a JSON list; the result passes the same check as a Dockerfile of the repository ([ADR-0032](../adr/0032-automatic-detection.md)) | Done + tests |
| Repository makes the panel read a file outside the checkout, or too much of one, while it looks for what to build | Files are opened without following links, only below the checkout, with a size limit each; at most 2000 packages of a workspace; nothing of the repository runs in the panel | Done + tests |
| Dockerfile fetches from the host network (ADD URL, variable base images) | Panel lint refuses `ADD` from URLs, `$` in `ADD`/`FROM`/`--from`, `ONBUILD`, odd escape directives | Done + tests. Residual: `ONBUILD` in a base image, and the base-image pull itself, run on the daemon's host network |
| Build output leaks secrets | No env values or build args reach the build; the log is stored per deployment and only shown in the panel. It goes to the AI only if the owner shares logs, scrubbed ([assistant](assistant.md)) | By design |
| A long build blocks other helper operations | Thread per connection (at most 8), separate build lock | Done + test |
| Backups leak secrets or the master key | Snapshots are encrypted by restic with the repository password; the S3 secret and password are sealed with the master key and never returned by the API, logged or put on the command line; staging directory 0700, key file 0600, removed after each run | Done + tests (fake restic; real restic 0.16.4 against a local S3) |
| A compromised panel or a hostile DNS answer sends backups to an internal address | https endpoint on a public DNS name only; every resolved address must be public; restic reaches the network only through a loopback proxy that allows that one `host:port` at the checked address | Done + tests |
| A tampered or foreign snapshot is restored | `keel restore` checks the manifest, the master key id, database integrity and that the key opens the stored repository password before `--apply`; old files are moved aside, not deleted | Done + tests (fake restic and a real restic round trip) |
| A compromised panel deletes the backups | Not prevented: the panel holds a key that can delete. Defense is an append-only key or object lock on the bucket, described in the backups runbook | Residual risk |
| One app fills the disk and stops the panel and other apps | Each volume is a fixed-size ext4 image, allocated in full when created; creation refused unless max(1 GiB, 5 % of the disk) stays free; `volume_full` alert at 90 % | Done + tests (real loop mount and Docker: writes stop with ENOSPC at the size) |
| Compromised panel mounts or binds a host path into a container | Requests carry only the app name, size and a container path; the helper derives every host path, binds only `mnt/<app>/data` and only while that app's own image is mounted (mount table + loop backing file checked); reserved container paths refused; the container's mounts are verified after start | Done + tests |
| Volume files are used to escalate (set-uid, devices, scripts) | Mounted `nosuid,nodev,noexec`; `data/` belongs to the remapped container root, not host root | Done + tests (real mount; exec from the volume fails with EACCES) |
| Files planted in the volume directory get mounted (symlinks, foreign images) | `/var/lib/keelhost-volumes` root-owned 0711, images 0600 in a 0700 directory; `mount-volumes` mounts only regular, root-owned files named after a valid app; symlinks and group/other-writable directories refused | Done + tests |
| The helper gains mount rights | The helper never mounts: a separate oneshot unit with only `CAP_SYS_ADMIN` and `CAP_SYS_RESOURCE` (to enlarge ext4) runs `mount-volumes`, which takes no input from the panel: sizes come from the images, and it unmounts only a volume whose image the helper marked for deletion | Done + tests (real units in a virtual machine) |
| An image's `VOLUME` lines write outside the quota | Not prevented: Docker's anonymous volumes are tolerated and unlimited | Residual risk (ADR-0012) |
| App output carries secrets to the panel or the browser through `docker.app_logs` | The helper replaces the container's own environment values (6 bytes or more, each line of multi-line values, passwords in URLs) before cutting lines; logs are not stored, and sent to the AI only if the owner shares them, scrubbed again ([assistant](assistant.md)) | Done + tests (fake and real Docker, fuzz target). Residual: short, encoded or non-environment secrets |
| App output attacks the terminal, the panel or the answer frame | Escapes and control characters removed, 2000 characters per line, 48 KiB per answer, 10 MiB read cap; the UI renders text only | Done + tests, fuzz target |
| Compromised panel stops, starts or reads another container on the host | Name derived by the helper, `keelhost.managed` and `keelhost.app` labels checked first; start refuses a bind mount other than the app's own mounted volume | Done + tests |
| Compromised panel reads or writes host files through the file manager | `VolumePath` cannot express `..` or an absolute path; every open starts at the app's own `data/`, only while its image is mounted, with `openat2` beneath, no links, no other mounts; the upload is named by a number | Done + tests, fuzz target |
| An app plants a link, device or pipe to trick the root helper | Links are never followed; only regular files are read or replaced; opens do not block on pipes; the listed kind comes from the entry itself | Done + tests |
| The file manager creates set-uid or root-owned files | New files are 0644 and belong to the owner of their folder; replaced files keep owner and mode without set-id bits; the volume is `nosuid,noexec` | Done + tests |
| Uploads or huge folders exhaust the panel or helper | 100 MiB per file, two uploads at once, spool emptied at start and after each upload; listing, removal depth and time are capped; file operations have their own lock | Done + tests |
| A file from an app runs as script in the panel's origin | Downloads are `application/octet-stream` attachments with `nosniff`; the editor shows plain text | Done + tests |
| Compromised panel reads or changes app data | Not prevented: that is what the file manager does. The audit log is written by the panel itself | Residual risk (ADR-0017) |
| A scheduled command reaches the host or escapes its container (`docker.run_task`) | The command is a list passed to Docker as entrypoint and arguments, never to a shell; the image must be pinned; the container gets the same hardening as an app and is checked as Docker created it before it starts; no ports; only the app's own mounted volume | Done + tests (fake; real Docker 29) + fuzz |
| Tasks pile up and exhaust the server | At most two at once and one per schedule, held by the helper itself; the app's limits; stopped at the time limit (at most 1 hour); always removed, and leftovers swept at start and before each task | Done + tests (fake; real Docker 29) |
| Task output carries secrets | Redacted by the helper like runtime logs before it leaves; the last 30 runs are stored in the panel's database, never sent to the AI | Done + tests; values under 6 bytes are not redacted |
| A pushed commit deploys malicious code by itself | Off by default; the owner turns it on per app and trusts the branch; the build and the container have the usual limits | By design (ADR-0018) |
| A compromised panel runs something else as a database (`database.run`) | Only the official `postgres` or `mariadb` image, the one of the engine it asked for, pinned; user, paths, options and mounts fixed in the helper; app hardening, checked as Docker created it before it starts | Done + tests (fake; real Docker 29 with production settings) + fuzz |
| Another app or the internet reaches a database | Only on the app's own network, no published port, passwords of 192 random bits | Done + tests |
| A compromised panel runs something else as Redis (`cache.run`) | Only the official `redis` image, pinned; user, command and options fixed in the helper; app hardening, no volume, checked as Docker created it before it starts | Done + tests (fake; real Docker 29 with production settings) + fuzz |
| A stranger installs a new WordPress site first | The site is set up before its web server starts; the installer pages always answer 403 | Done + tests (real Docker 29) |
| Code uploaded through a WordPress plugin runs | PHP files under `wp-content/uploads` answer 403. A plugin that writes elsewhere in the site is not stopped; the container holds that site only | Residual risk (ADR-0026) |
| A dump leaks or fills the disk | Written by the helper to a root-only file with a name it derives; fixed `pg_dump` or `mariadb-dump` command; the disk's reserve stays free; complete or not at all; reading it through the panel is audited | Done + tests |
| An attacker in an app takes over its database server | Not prevented: with PostgreSQL the app's user is a superuser. The container holds only that app's data, cannot run files from its volume and has no capabilities | Residual risk (ADR-0019) |
| Compromised panel reads or writes host files through `volume.export` or `volume.import` | A request names the app and one flag; the helper derives the path and works only while that app's own image is mounted; every open starts at the volume with `openat2` beneath, no links, no other mounts | Done + tests, fuzz target |
| A forged or damaged archive from the bucket writes outside the volume | Names are relative and cannot hold `..`; nothing is written through a link, also not one the archive brings; owners stay in the container's range; no devices, no set-id bits; unpacked beside the old files, which it replaces only when complete | Done + tests, fuzz target (tried with 300,000 random inputs, not yet with libFuzzer) |
| A backup leaves an app paused | Resumed as soon as the copy is made, after 20 seconds at the latest, also on errors and when the panel goes away; a helper that starts resumes what a crash left | Done + tests (fake; real Docker 29) |
| Something writes to a volume while it is replaced | Refused while a container of the app runs; until the end the helper starts no container or task of that app and opens none of its files | Done + tests |
| Half a volume passes for a backup | restic's input is closed only after the helper confirmed the archive, otherwise restic is killed first; an archive without its end is refused at restore | Done + tests (restic 0.16.4 against a local S3 server) |
| `volume.destroy` deletes data that is in use, or something else than a volume | The request names an app and which of its two volumes, never a path; refused while any container on the host mounts it, whatever the panel says; the kernel refuses to unmount open files, and then the image gets its name back | Done + tests (fake; real ext4 in a virtual machine) |
| A volume grows until the disk is full, or shrinks and loses data | The space is taken first, and the same reserve as for a new volume stays free; a smaller size is refused | Done + tests |
| `docker.clean_images` removes images that something needs | Images of any container stay; only names under `keelhost.invalid`, pulled images that the panel names by digest, and nameless ones; never forced | Done + tests (fake; real Docker 29) |
| A compromised panel deletes volumes that no container uses, or the images kept for rollbacks | Not prevented: this is what the panel is for, and it can remove an app's containers first. Defense is a backup whose key cannot delete | Residual risk (ADR-0030, ADR-0031) |
| App files in the bucket are read or changed by others | Encrypted and authenticated by restic like the panel's own data | Done + tests (restic 0.16.4 against a local S3 server) |
| Privilege escalation through the helper's systemd unit | `CapabilityBoundingSet`, `RestrictAddressFamilies=AF_UNIX AF_NETLINK`, `SystemCallFilter=@system-service` | Unit written, not tested on a host yet |

## Host SSH (`keel ssh`, ADR-0013)

`keel ssh` is run by the owner over SSH, as root. The panel cannot start it
and the helper has no operation for SSH, so a compromised panel or app
cannot change how the owner logs in.

| Threat | Control | Status |
| --- | --- | --- |
| Password guessing against SSH | `keel ssh harden`: key-only (`PasswordAuthentication no`, `AuthenticationMethods publickey`), `MaxAuthTries 3`, `LoginGraceTime 30`, `MaxStartups 10:30:60`; root login off or key-only | Done + tests (real sshd: passwords refused after harden) |
| Many connections from one address | `KEELHOST-IN` drops new SSH connections above 10 per minute per source (IPv6 per /64), not from `lo` | Done (real iptables: 10 of 15 accepted); IPv6 not tried |
| The owner locks themselves out | Refuses without a sudo account (or root) with a key; `sshd -t` and `sshd -T` checked before reload; timer undoes it unless `confirm` runs from an SSH login that started after the reload; boot guard undoes an unconfirmed change after a restart | Done + tests (real sshd, stand-in timer); systemd timer and boot guard not tried on a host |
| Another sshd file silently overrides the hardened settings | `sshd -T` compared with every setting after writing; mismatch removes the file and names the option; `confirm` checks again | Done + tests (real sshd) |
| Weak forwarding lets a stolen session reach other hosts | `AllowAgentForwarding no`, `X11Forwarding no`, `GatewayPorts no`, `PermitTunnel no`; `AllowTcpForwarding local` kept for the panel tunnel | Done |
| A stale `confirm` from an old or multiplexed session | The nearest `sshd`/`sshd-session` ancestor must have started after the recorded reload time, on the same boot | Done + tests (real sshd) |
| Unpatched packages | `unattended-upgrades` for `-security` pockets only, no automatic reboot | Done (dry run with real unattended-upgrades) |

## Host firewall (`firewall.*`, ADR-0022)

| Threat | Control | Status |
| --- | --- | --- |
| A program the owner forgot is reachable from the internet | nftables table `inet keelhost`, closed by default; on after a first install (unless ufw is on); loaded before the network is up | Done + tests (real packets over IPv4 and IPv6 in CI); the boot unit not tried on a VPS yet |
| Compromised panel closes SSH to lock the owner out | No argument names SSH; the helper finds the ports itself and accepts them before the blocked addresses; it refuses to turn on when it finds none | Done + tests |
| A mistaken or malicious rule set cuts the owner off | 120-second trial kept by the helper; open connections are filtered too, so a tunnel that no longer works cannot confirm; only confirmed rules are on disk; `keel firewall off` from the console | Done + tests (real packets) |
| Compromised panel injects nftables syntax | The script is built from parsed numbers and networks; notes never reach it; `nft -f -` on stdin, no shell | Done + tests, fuzz target |
| Compromised panel opens dangerous ports | Docker API, Caddy admin, panel and app ports refused; database ports only to named addresses; networks no wider than /8 and /16 | Done + tests |
| Compromised panel turns the firewall off or opens other ports | Not prevented: the panel manages it. A stolen browser session needs a fresh code | Residual risk |
| Another tool flushes the rules | The helper compares a mark in the table with its rules every 30 seconds and loads them again | Done + tests |
| The panel's user reads or replaces the saved rules | `/var/lib/keelhost-firewall` is root's, 0700; files 0600, replaced atomically | Done + tests |

## SSH guard (`ssh_guard.*`, ADR-0028)

| Threat | Control | Status |
| --- | --- | --- |
| Password guessing at 10 connections a minute | 10 failures in 10 minutes block the address for an hour, then a day | Done + tests (real packets; real sshd 9.6 and journald in a container) |
| An attacker gets the owner's address blocked with a crafted user name | The address is read from the end of sshd's message; a failed login needs a full TCP connection from the address itself | Done + tests (real sshd) |
| Another program writes fake sshd messages | Only entries that journald marks `_UID=0` and `_COMM=sshd` or `sshd-session` | Done |
| Compromised panel blocks the owner | No operation can block an address | Done + tests |
| The owner blocks themselves | Addresses with a login in the last 30 days are exempt; open connections go on; blocks end by themselves; `keel firewall unblock` | Done + tests |
| A flood of addresses fills memory | At most 4,096 counted sources; nftables sets of 65,535 entries | Done + tests |
| Compromised panel turns it off or lifts blocks | Not prevented; a stolen browser session needs a fresh code | Residual risk |

## Web protection (ADR-0029)

| Threat | Control | Status |
| --- | --- | --- |
| Scanners fetch `.env` or `.git` that a deploy published by accident | 404 from Caddy for a fixed list of names in any folder, on by default; decoded and case-insensitive | Done + tests (real Caddy 2.11.9: encoded, doubled and `..` paths) |
| An internal app is open to the internet | Optional list of addresses per app; others get a 403 before the app | Done + tests (real Caddy) |
| Many connections that send almost nothing (slowloris) | 10 s for a request's head, 64 KiB for its size, 2 min idle | Done + tests (real Caddy) |
| Compromised panel injects Caddy configuration through these settings | A switch and parsed networks only; the helper builds the JSON | Done + tests |
| A compromised panel turns it off for an app | Not prevented | Residual risk |

## Out of scope for phase 0

The release chain has controls in the blueprint but no code yet.
