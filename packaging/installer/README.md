# Installer

`install.sh` sets up Keelhost on a fresh Ubuntu 24.04 or Debian 12 VPS.
Steps for a real server: `docs/runbooks/install.md`.

What it does, in order:

1. Preflight: root, OS version, at least 1 GB RAM and 5 GB free on `/var`,
   `systemd-creds`, ports 80/443 free, a complete release bundle. It asks
   before going on if Docker already has containers (userns-remap hides them).
2. Installs `docker.io`, `iptables`, `git` and `restic` from the distribution.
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
9. Master key: `keel gen-master-key | systemd-creds encrypt` into
   `/etc/keelhost/master-key.cred` (TPM-bound when the server has a TPM).
   An existing key is kept.
10. Starts the services and prints a one-time setup token.

`--dry-run` prints every change without making it. `--uninstall` removes the
services and binaries but keeps `/var/lib/keelhost` and `/etc/keelhost`;
add `--purge` to delete them too.

Not done yet (later phases): SSH hardening (only after a second session
proves key login works), unattended-upgrades, rollback of the Docker
config, and signature checks on the bundle.
