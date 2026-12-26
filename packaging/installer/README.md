# Installer

`install.sh` sets up Keelhost on a fresh Ubuntu 24.04 or Debian 12 VPS.
Steps for a real server: `docs/runbooks/install.md`.

What it does, in order:

1. Preflight: root, OS version, at least 1 GB RAM and 5 GB free on `/var`,
   `systemd-creds`, ports 80/443 free, a complete release bundle. It asks
   before going on if Docker already has containers (userns-remap hides them).
2. Installs `docker.io`, `iptables`, `nftables`, `git` and `restic` from the distribution.
3. Creates the `keelhost` and `caddy` system users.
4. Installs the binaries to `/usr/lib/keelhost/`, the web UI to
   `/usr/share/keelhost/web/`, `keel` to `/usr/bin/keel`, Caddy to
   `/usr/bin/caddy`, and writes `/etc/keelhost/helper.env`.
5. Docker: `packaging/docker/daemon.json` (userns-remap, `icc=false`, ports
   published on 127.0.0.1 by default, `no-new-privileges`, `local` log
   driver capped at 3 × 10 MB). The old file is kept as
   `daemon.json.before-keelhost`.
6. `keelhost-firewall.service` (`packaging/firewall/`): blocks containers from
   cloud metadata addresses and from the host's own services, and drops new
   connections from public interfaces straight to containers.
7. Kernel hardening: `packaging/sysctl/90-keelhost.conf`.
8. Caddy: base unit if the host has none, the Keelhost drop-in, and the
   bootstrap config with the admin API on a root-only socket.
9. ufw: when it is on, allows 80/tcp and 443/tcp for Caddy (some images,
   such as Vultr's Ubuntu 24.04, allow only SSH). The uninstaller keeps
   these rules.
10. Master key: `keel gen-master-key | systemd-creds encrypt` into
   `/etc/keelhost/master-key.cred` (TPM-bound when the server has a TPM).
   An existing key is kept.
11. Starts the services and prints a one-time setup token.

12. On a first install, turns on the host firewall (`keel firewall on`): SSH,
    80 and 443 stay open, every other port closes. It is skipped when ufw is
    on, when nobody is logged in over SSH, or with `--no-firewall`. Rules are
    in `/var/lib/keelhost-firewall`; `keelhost-hostfw.service` loads them at
    boot. The uninstaller turns it off (`docs/runbooks/firewall.md`).

It also turns on `unattended-upgrades` for security updates only, without
automatic reboots. `--harden-ssh` runs `keel ssh harden` at the end:
key-only logins, rolled back after 10 minutes unless you run
`keel ssh confirm` from a new SSH login (`docs/runbooks/ssh.md`).

`--dry-run` prints every change without making it. `--uninstall` removes the
services and binaries but keeps `/var/lib/keelhost`,
`/var/lib/keelhost-firewall` and `/etc/keelhost`;
add `--purge` to delete them too (app volumes only after you type yes).

`--update` is how `keel update` runs the installer of a new release: it
keeps the versions of installed packages, restarts Docker and Caddy only when
their own files changed, and prints no setup token. `keel update` saves the
files in `managed-paths` first, to go back to them. When `install.sh` starts
to write another file, add it there; `managed-paths.test.sh` checks that.

The installer does not check signatures: `keel update` does that for an
update, and you do it for the first install (step 1 of the main README).
