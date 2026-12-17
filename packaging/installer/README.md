# Installer (MVP, not written yet)

Planned behaviour, from the blueprint:

1. Preflight: Ubuntu 24.04 / Debian 12, RAM, disk, ports 80/443 free.
2. Create the `keelhost` system user; write `/etc/keelhost/helper.env` with its
   UID/GID; install binaries to `/usr/lib/keelhost/`.
3. Install Docker with `userns-remap`, `icc=false`, log driver `local`
   (10 MB × 3), and the `DOCKER-USER` nftables rules (metadata IP and host
   subnet drops).
4. Install the signed Caddy build, write `packaging/caddy/bootstrap.json`.
5. Generate the master key with `systemd-creds encrypt` (TPM-bound when
   available).
6. Host hardening (sysctl, SSH, unattended-upgrades) with dry-run and rollback;
   SSH changes only after a second session proves key login works.
7. Print a one-time bootstrap token for the first login over an SSH tunnel.
