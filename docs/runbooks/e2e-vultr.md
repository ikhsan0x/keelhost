# Runbook: real-server test on Vultr

`.github/workflows/e2e-vultr.yml` installs Keelhost on a fresh Vultr VPS,
tests it from the inside, from the outside and in a browser, and deletes
the server again. It runs only when someone starts it by hand.

Status: four runs on Vultr, on 2026-12-18 and 2026-12-19 (results at the
end). Each fix found by a run is listed under it. The fourth run passed
everything but one check that was the test's own mistake.

## Cost

Every run creates one paid server per system and deletes it at the end,
also when a check fails or the run is cancelled.

| Plan | Price (Vultr catalog, 2026-12-18) | A run (about 30-45 min) |
| --- | --- | --- |
| `vc2-1c-1gb` (default) | $0.007 an hour | about $0.007 per system |
| `vc2-1c-2gb` | $0.014 an hour | about $0.014 per system |

`os: both` creates two servers at the same time, so it costs twice as much.
The price is the same in every region except `sao`. It is billed to the
Vultr account whose API key is in the secret.

## Before the first run

1. Repository Settings > Secrets and variables > Actions: a secret named
   `VULTR_API_KEY` with a Vultr API key. Use a key you can delete after
   testing.
2. Vultr account > API > Access Control must allow GitHub's runners
   ("Allow all IPv4"), or every call answers 401. The workflow does not
   print the key, and a pull request from a fork never sees it.
3. Optional, for backups: secrets `E2E_S3_ENDPOINT` (`https://...`),
   `E2E_S3_BUCKET`, `E2E_S3_ACCESS_KEY_ID`, `E2E_S3_SECRET_ACCESS_KEY` and
   `E2E_S3_REGION` (`auto` on R2). Each run writes under
   `keelhost-e2e/<run id>-<system>/` in that bucket; delete it afterwards.
   Without these secrets the backup checks show SKIP.

## Run it

Actions > e2e-vultr > Run workflow, then choose:

- `os`: `ubuntu-24.04`, `debian-12` or `both`.
- `region`: a Vultr region id, for example `ewr`, `sgp` or `fra`.
- `plan`: `vc2-1c-1gb` (the blueprint's 1 GB target) or `vc2-1c-2gb`.
- `git_url`, `static_url`: other public repositories for the Git build and
  the static site, if the defaults (`docker/welcome-to-docker` and
  `mdn/beginner-html-site`, branch `main`) stop working.

Only one run goes at a time. The run's page shows a table of every check;
the artifacts hold the installer log, the server's journals, screenshots of
each panel page and the build logs.

## What it checks

1. Builds the bundle on Debian 12 (so the same binaries run on both
   systems): `keelhost`, `keelhost-helper`, `keel`, Caddy with the
   Cloudflare module, and the web UI.
2. Deletes any leftover test server older than 2 hours, then creates the
   server with a key made for this run, IPv6 on, tags `keelhost-e2e` and
   `run-<id>-<attempt>`.
3. Records what the image ships with: OS, OpenSSH, `ssh.socket`, the SSH
   defaults, and whether ufw is on. When it is, the installer must open 80
   and 443.
4. `install.sh --dry-run`, then `install.sh --yes --harden-ssh` as a sudo
   user. `keel ssh confirm` must be refused over the connection that was
   open during `harden` and accepted from a new login.
5. On the server: every service active, the panel on 127.0.0.1:8470 only,
   no other public listener, containers cannot reach 169.254.169.254 or
   the host's own services, the SSH rate-limit rule for IPv4 and IPv6,
   unattended-upgrades limited to security pockets, idle memory.
6. From outside: a port scan of 1-10000 finds only 22, 80 and 443; an
   unknown host name gets Caddy's 404; SSH offers keys only; root cannot
   log in.
7. The host firewall without ufw: a test program on port 9876 is reachable,
   `keel firewall on` closes it, and SSH, 80 and 443 still answer. After
   the restart in step 12 the rules must be loaded again.
8. Browser (Chromium through an SSH tunnel): first-account setup with
   TOTP, sign out, sign in, then every page (Apps, Dashboard, Alerts,
   Audit log, Backups, Settings) without console or server errors. Then
   three deploys: an image with a 64 MiB volume, a Git repository with a
   Dockerfile, and a static site from Git. Each must reach `live`; the
   containers must run and the volume must be mounted. Then the volume grows
   to 128 MiB while its app runs, old images are removed without touching a
   live app, and the volume of a fourth app is deleted after that app. The
   audit log hash chain must verify.
9. HTTPS: each app has a name under `<ip-with-dashes>.sslip.io`, which
   points at the server, so Caddy can get a real Let's Encrypt certificate
   over HTTP-01 without Cloudflare. Let's Encrypt limits how many
   certificates all of sslip.io gets in a week, so a failure here is a
   WARN, not a FAIL.
10. With the `E2E_S3_*` secrets: a backup from the panel, then
    `keel restore latest` and `keel restore latest --apply`.
11. `keel ssh harden --minutes 2` without confirm: the timer must undo it.
12. `harden --minutes 30` without confirm, then a restart: the boot guard
    must undo it, and every service, app container and volume must come
    back.
13. Fetches the journals, then 15 quick SSH connections from outside: some
    must be dropped by the rate limit.
14. `install.sh --uninstall --yes`: services and binaries removed, data
    kept.
15. Deletes the server and waits until the Vultr API no longer knows it. A
    last job deletes every server with this run's tag, in case the test job
    died, and fails if one is left.

## Not covered yet

- Cloudflare DNS records and DNS-01: needs a zone and a token.
- IPv6 rate limit from outside: GitHub's runners have no IPv6, so only the
  `ip6tables` rule is checked.
- Backups and restore without the `E2E_S3_*` secrets, and so restic 0.14 on
  Debian 12.
- Questions to the AI: needs a provider and its key. Only the assistant's own
  checks run.
- Private Git repositories: needs a repository and its token.
- The host firewall over IPv6 from outside, and turning it on from the panel.
  The firewall checks above were added on 2026-12-26 and have not run yet.

## If a run fails

- Open the run's summary table first; FAIL rows say what was seen.
- `server-logs.tar.gz` in the artifacts has the journals of every Keelhost
  unit, Caddy, Docker and SSH, the previous boot, `sshd -T`, the firewall
  rules and `docker ps`.
- If the run page shows the "Delete the server" step or the `cleanup` job
  red, look in the Vultr panel for an instance labelled `keelhost-e2e-...`
  and delete it by hand. The next run also deletes it if it is older than
  2 hours.

## Results

### 2026-12-19, Vultr ewr, vc2-1c-1gb, Ubuntu 24.04 (run 50535782033)

After the CSP meta fix and the boot wait. The server lived about 20
minutes and was deleted; the cleanup job found none left. 58 checks
passed: every page without a CSP error, the three deploys (Git build live
after 257 s), HTTPS for all three, and every service after the restart
(the boot finished as "running" before the checks). Idle memory: 409 MB of
955 MB.

One check failed because of the test itself: Chromium logs the expected
401 from `/api/auth/me` while signed out (on the setup and sign-in pages)
as a console error. The browser check now expects those and lists the URL
of any other 4xx answer.

### 2026-12-19, Vultr ewr, vc2-1c-1gb, Ubuntu 24.04 (run 50510754994)

After the CSP header fix. The server lived about 20 minutes and was
deleted; the cleanup job found none left. The three deploys (Git build
live after 341 s this time), HTTPS for all three and everything else passed
again, with two exceptions, both fixed afterwards:

- The console error was still there: the shell's own CSP in a `<meta>` tag
  (from `vite.config.ts`) also refused the announcer style, and browsers
  enforce both policies. The meta policy now allows the same hash, and
  `check:csp` checks it.
- After the restart, `docker`, `keelhost-firewall`, `keelhost-helper` and
  `keelhost` were not yet active when checked, although the app containers
  were running a moment later. The check ran right after SSH came back, so
  the test now waits for `systemctl is-system-running --wait` first and
  records each unit's state and last journal lines when one is not active.

### 2026-12-19, Vultr ewr, vc2-1c-1gb, Ubuntu 24.04 (run 50428252744)

After the fixes from the first run. The server lived about 25 minutes and
was deleted; the cleanup job found none left.

Passed: everything the first run passed, and now the Git build
(`docker/welcome-to-docker`, live after 182 s), the static site (live after
5 s), the installer's ufw rules for 80 and 443, and HTTPS with real Let's
Encrypt certificates for all three apps under sslip.io (each answered
200). Idle memory with three apps: 416 MB of 955 MB. Backups: SKIP (no
`E2E_S3_*` secrets).

Failed, fixed afterwards: a console error on every page. SvelteKit sets an
inline style on its route announcer (the hidden live region for screen
readers), which `style-src 'self'` refused. The CSP now allows that one
style by hash (`'unsafe-hashes'`), and `bun run check:csp` in CI fails if
the bundle has any other inline style or that one changes.

### 2026-12-18, Vultr ewr, vc2-1c-1gb, Ubuntu 24.04 (run 50409790398)

Ubuntu 24.04.5, kernel 6.8.0-155, OpenSSH 9.6p1 (`ssh.service`, not
`ssh.socket`), 955 MB RAM, ufw on with only 22 allowed. The server lived
about 20 minutes and was deleted; the cleanup job found none left.

Passed: install with `--harden-ssh`, `confirm` refused over the old
connection and accepted from a new one, every service, panel on loopback
only, the port scan, Caddy's 404, keys-only SSH, root refused, the
rate-limit rules and the 15-connection test, security-only updates,
containers kept from metadata and host services, first-account setup and
TOTP sign-in in Chromium, the image deploy (live after 5 s) with its volume
on a loop device, the audit chain, the 2-minute rollback timer, the boot
guard and every service after a restart, and the uninstaller. Idle memory
with one app: 408 MB of 955 MB.

Failed, fixed afterwards:

- Git and static-site builds: "cannot open the build context: Function
  not implemented". `RestrictSUIDSGID=yes` in the helper unit makes
  `openat2` fail with ENOSYS. Removed from the helper unit, with a test in
  `tests/security/helper_unit.rs`.
- A console error on every page: the CSP (`style-src 'self'`) refused the
  inline `style="display: contents"` in `app.html`. Moved to `app.css`.
- ufw on the image allowed only SSH, so Caddy could not get certificates
  or serve apps. The installer now allows 80 and 443 when ufw is on.

### 2026-12-18, cloud sandbox, systemd in a privileged Ubuntu 24.04 container

Not a VPS: the steps were run against a container to check the scripts.
Passed: bootstrap and upload, `--dry-run`, the install itself, `confirm`
refused over the old connection and accepted from a new one, every service
but the panel, the port scan (22, 80, 443), Caddy's 404, keys only, root
refused, the rate-limit rules for IPv4 and IPv6, security-only updates, no
metadata or host access from containers, the 2-minute rollback timer, 15
quick connections (12 accepted, 3 dropped), and the uninstaller.

Found and fixed: Caddy could not start, because the installer put its
config in `/etc/keelhost`, which the `caddy` user cannot enter. It is now
`/etc/caddy/keelhost-bootstrap.json`.

Limits of the sandbox, not checked there: systemd credentials (the panel
needed a stand-in for its master key), loop-device volumes, `openat2` for
build contexts, Docker Hub pulls, a restart, and the browser (Chromium
could not be downloaded).
