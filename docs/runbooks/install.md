# Runbook: install Keelhost on a VPS

Status: written in phase 1 and checked with `--dry-run` only. The firewall
rules were applied and removed in a container (container to host traffic
was blocked, then allowed again). Nobody has run the whole installer on a
real VPS yet; the first person to do so should record the results at the
end of this file.

## You need

- A fresh, disposable VPS: Ubuntu 24.04 or Debian 12, at least 1 GB RAM,
  5 GB free disk, a public IPv4 address, SSH key login.
- A release bundle: a directory with `keelhost`, `keelhost-helper`, `keel`,
  `caddy` and `web/` (the built UI). Until releases are published, build it:

  ```sh
  cargo build --release -p keelhost -p keelhost-helper -p keel
  (cd apps/web && bun install --frozen-lockfile && bun run build)
  packaging/caddy/build-caddy.sh dist/
  cp target/release/{keelhost,keelhost-helper,keel} dist/
  cp -R apps/web/build dist/web
  ```

- For HTTPS on real domains: a Cloudflare zone and an API token with
  Zone · DNS · Edit on that zone only.

## Steps

1. Copy the repository's `packaging/` directory and the bundle to the server.
2. Preview: `sudo packaging/installer/install.sh --bundle dist --dry-run`
3. Install: `sudo packaging/installer/install.sh --bundle dist`. Add
   `--harden-ssh` to allow SSH keys only; then confirm from a new SSH
   login as the installer says (`docs/runbooks/ssh.md`).
4. On your computer: `ssh -L 8470:127.0.0.1:8470 you@server`, then open
   http://localhost:8470.
5. Paste the setup token the installer printed (or run
   `sudo -u keelhost keel bootstrap-token` for a new one), choose a username,
   scan the QR code with an authenticator app, choose a password, and save
   the recovery codes. Later, add a passkey under Settings
   (`docs/runbooks/account.md`).
6. Settings: enter the server's public IPv4 (and IPv6 if it has one) and the
   Cloudflare token.
7. Apps: create an app with a public image (for example
   `nginxinc/nginx-unprivileged:alpine`, port 8080) and a domain in your
   zone, then Deploy. The job creates DNS-only A/AAAA records, pulls the
   image, starts the container, checks it answers, and adds the Caddy route.
   Caddy then gets a certificate over HTTP-01.

## Checks

- `systemctl status docker keelhost-firewall caddy keelhost-helper keelhost`
- `systemctl status keelhost-volumes.path` is active (app volumes,
  `docs/runbooks/volumes.md`).
- `sudo keel ssh status` shows "applied and confirmed" when you used
  `--harden-ssh` and confirmed it, and `sudo iptables -S KEELHOST-IN` has
  the SSH `hashlimit` rule (`docs/runbooks/ssh.md`).
- `sudo unattended-upgrade --dry-run --debug` lists only security pockets
  under "Allowed origins are".
- `curl -sI https://<domain>` answers from the app with a valid certificate.
- `ss -ltnp` shows app ports only on 127.0.0.1; 8470 only on 127.0.0.1.
- From another machine, scan the server: only 22, 80 and 443 are open
  (`docs/runbooks/docker-vs-ufw-port-scan.md`).
- `docker run --rm alpine wget -T3 -qO- http://169.254.169.254/` fails.
- `free -m` while idle with one app deployed (the blueprint's 1 GB target).

## Undo

`sudo packaging/installer/install.sh --uninstall` (keeps data) or add
`--purge` (app volumes are only deleted after you type yes). App containers
keep running; remove them with
`docker ps -a --filter label=keelhost.managed=true` and `docker rm -f`.

## Results

(Record date, provider, OS, versions, and anything that failed.)
