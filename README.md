# Keelhost

A lightweight, security-first, self-hosted hosting panel for small Linux
VPSes. Deploy container images, Dockerfiles from Git and static sites behind
automatic HTTPS, with backups, monitoring and an audit log, from one panel
built to stay small on a 1 GB server.

> [!WARNING]
> **Alpha. Do not use it on a server you care about yet.**
> The features below have unit and integration tests, and several were run
> against the real tools (Caddy 2.11.9, Docker 29.10.1, restic 0.16.4 with a
> local S3 server, OpenSSH 9.6). The installer, HTTPS with Let's Encrypt and
> the web UI also [passed on real Ubuntu 24.04 servers](docs/runbooks/e2e-vultr.md)
> in December 2026. These have not been tried on a real server yet: the host
> firewall and SSH blocks, app volumes in backups, app templates, the
> assistant, `keel update`, Cloudflare DNS, Cloudflare R2 or AWS S3, and
> Debian 12. If you try it, use a fresh, disposable VPS, and please report
> what happened.

**[Try the live demo](https://ikhsan0x.github.io/keelhost/dashboard)** (sample data, runs only in
your browser) or [browse all eleven pages on desktop and mobile](screenshots/README.md).

[![Keelhost dashboard showing server usage, recent activity and application health](screenshots/dashboard.png)](screenshots/README.md)

## Contents

- [What it does](#what-it-does)
- [How it works](#how-it-works)
- [Requirements](#requirements)
- [Tutorial: from a fresh VPS to your first app](#tutorial-from-a-fresh-vps-to-your-first-app)
  - [1. Get Keelhost](#1-get-keelhost)
  - [2. Install on the server](#2-install-on-the-server)
  - [3. Open the panel and create your account](#3-open-the-panel-and-create-your-account)
  - [4. Server addresses and Cloudflare](#4-server-addresses-and-cloudflare)
  - [5. Deploy your first app](#5-deploy-your-first-app)
  - [6. Set up backups](#6-set-up-backups)
  - [7. Allow SSH keys only](#7-allow-ssh-keys-only)
  - [Check the server](#check-the-server)
  - [Update](#update)
  - [Uninstall](#uninstall)
- [The `keel` command](#the-keel-command)
- [Documentation](#documentation)
- [Development](#development)
- [Contributing](#contributing)
- [Security](#security)
- [License](#license)

## What it does

Working now (alpha):

- **Deploy apps** from a Git repository or a public container image.
  Keelhost uses the repository's Dockerfile, or finds out by itself how to
  build and start an app for Node.js, Bun, Python or Go, or serves the pages.
  Private
  repositories work with a read-only access token. Each app gets
  its own Docker network, memory and CPU limits, a health check before
  traffic switches, and build logs for Git builds. Runtime logs, stop, start
  and restart from the app page. Optionally, new commits deploy by themselves:
  within about 5 minutes, or right after a push with a webhook from GitHub,
  GitLab, Forgejo, Gitea or Bitbucket
  ([guide](docs/runbooks/deploy-on-push.md)).
- **Scheduled tasks**: run a command of an app on a cron schedule, in its own
  container with a time limit, with history, output and an alert on failure.
- **HTTPS** through Caddy. With a Cloudflare API token, deploys also create
  the DNS records for each domain.
- **Volumes**: one persistent directory per app, with a fixed size limit
  that you can raise while the app runs, and a file manager for what is in it.
- **Old images** go by themselves after a deploy. The last 5 versions of each
  app stay for a rollback; you can change that number.
- **Databases**: a PostgreSQL or MariaDB server per app, reachable by that app
  only, with dumps, and a Redis per app for caching.
- **WordPress** in one form: the site, its database and HTTPS, already set up
  with your administrator, so nobody else can claim it first.
- **Backups** of the panel's database, master key, app database dumps and the
  files in app volumes to an S3-compatible bucket (Cloudflare R2, AWS S3,
  Backblaze B2, Wasabi, MinIO) with restic, on a daily schedule. The files of
  an app come back with a button, the whole panel with `keel restore`.
- **Monitoring**: host and container charts, alerts (disk full, memory or
  CPU high, app down, restart loop, out of memory, volume almost full,
  database or Redis down, backup or scheduled task failed), and one HTTPS webhook for Slack or Discord.
- **Assistant**: finds known causes (crashes, out of memory, wrong port,
  failed deploys, full disks, missing DNS) without any AI, and proposes plans
  that run only after you approve them. Optionally ask questions to an AI
  model of your choice, with your own key; app logs stay on the server unless
  you share them.
- **Your own AI app**: connect Claude Code or Claude Desktop over SSH (MCP).
  It sees apps, metrics and, if you allow it, logs; it deploys, restarts and
  rolls back only with the rights you give its token, and can propose plans
  that you approve in the panel. It never sees secret values.
- **Security**: login with a password plus an authenticator app or a passkey,
  recovery codes, `keel recover` for a lost account, a fresh second factor for
  risky actions, a hash-chained audit log, secrets sealed with a master key
  kept in `systemd-creds`, a host firewall that closes every port but SSH, 80
  and 443 and undoes a change that would lock you out, blocking of addresses
  that guess SSH passwords, hidden files and security headers for every app and
  an optional list of who can open it, network rules that keep
  containers away from the host and cloud metadata, key-only SSH with
  automatic rollback, and automatic security updates.
- **API** for your own scripts and CI, with tokens that can do only what you
  allow (read, deploy, operate...), for every app or some, and always end.
- **Updates**: `keel update` installs a newer release after checking its
  signature, and goes back by itself when the new version does not start.

Planned, not built yet: `keel lockdown`, remote nodes, and releases for
arm64. Architecture decisions are in [docs/adr/](docs/adr/README.md).

## How it works

```
 browser ──SSH tunnel──▶ keelhost (panel, non-root, 127.0.0.1:8470)
                              │  typed operations from an allowlist,
                              ▼  over a Unix socket checked with SO_PEERCRED
                         keelhost-helper (root) ──▶ Docker, Caddy, firewall, volumes
```

- `keelhost`: the panel (API, web UI, job engine). Runs as the `keelhost`
  user and never touches Docker or Caddy itself.
- `keelhost-helper`: a small root helper. The only process that talks to
  Docker, Caddy and the firewall, and only through a fixed list of checked
  operations ([ADR-0001](docs/adr/0001-model-dua-proses.md),
  [ADR-0007](docs/adr/0007-protokol-helper.md),
  [threat model](docs/threat-model/helper.md)).
- `keel`: the admin command you run on the server over SSH.
- Caddy serves the apps on ports 80 and 443. Apps listen on 127.0.0.1 only.

The panel itself is never exposed to the internet: you reach it through an
SSH tunnel. If you open a public address for webhooks, Caddy passes on three
kinds of requests to a separate, much smaller listener, and nothing else
([ADR-0035](docs/adr/0035-deploy-on-push.md)).

## Requirements

**Server**

- A fresh Ubuntu 24.04 or Debian 12 VPS with systemd 250 or newer.
- At least 1 GB RAM and 5 GB free on `/var`.
- A public IPv4 address (IPv6 optional).
- SSH login with a key, and ports 80 and 443 free.
- Open to the internet: 22 (SSH), 80 and 443. Nothing else is needed.

The installer adds `docker.io`, `iptables`, `git`, `restic` and
`unattended-upgrades` from the distribution.

**A domain** you can point at the server. Optional: a Cloudflare zone and an
API token with *Zone · DNS · Edit* on that zone only, so deploys create the
DNS records for you. Without it, you create the A/AAAA records yourself.

**To build it yourself** (on another Linux machine, see below): Rust 1.97.0
(pinned in `rust-toolchain.toml`), Bun (CI uses 1.4.4), Go (to build Caddy
with xcaddy), and a C compiler.

## Tutorial: from a fresh VPS to your first app

Read [docs/runbooks/install.md](docs/runbooks/install.md) as well before you
start; it has more detail and the full list of checks.

### 1. Get Keelhost

**Download a release.** The [Releases
page](https://github.com/ikhsan0x/keelhost/releases) lists them all. On the
server, with the version you want:

```sh
v=0.1.0
base=https://github.com/ikhsan0x/keelhost/releases/download/v$v
curl -fLO "$base/keelhost-$v-linux-amd64.tar.gz" -fLO "$base/SHA256SUMS" -fLO "$base/SHA256SUMS.sig"
curl -fLO https://raw.githubusercontent.com/ikhsan0x/keelhost/main/packaging/release/release-keys
ssh-keygen -Y verify -f release-keys -I keelhost-release -n keelhost-release -s SHA256SUMS.sig < SHA256SUMS
sha256sum --check --ignore-missing SHA256SUMS
tar -xzf "keelhost-$v-linux-amd64.tar.gz"
cd "keelhost-$v"
```

Go on only when `ssh-keygen` prints `Good "keelhost-release" signature` and
`sha256sum` prints `OK`.

**Or build it yourself**, on a Linux machine with the same OS version and CPU
architecture as your server:

```sh
git clone https://github.com/ikhsan0x/keelhost.git
cd keelhost
bun install --frozen-lockfile && bun run build
packaging/caddy/build-caddy.sh dist/
cargo build --release --locked -p keelhost -p keelhost-helper -p keel
cp target/release/{keelhost,keelhost-helper,keel} dist/
cp -R apps/web/build dist/web
packaging/release/pack.sh dist release
```

This makes the same `keelhost-<version>-linux-amd64.tar.gz`, in `release/`.
Copy it to the server, unpack it there and go into its directory.

### 2. Install on the server

Preview every change first, then install:

```sh
sudo packaging/installer/install.sh --dry-run
sudo packaging/installer/install.sh
```

The installer checks the server, installs Docker with a hardened
configuration (userns-remap, ports published on 127.0.0.1, no traffic
between containers), the firewall, Caddy, the panel and the helper,
seals a new master key with `systemd-creds`, and prints a **setup token**
that is valid for 30 minutes. Every step it takes:
[packaging/installer/README.md](packaging/installer/README.md).

On a first install it also turns on the **host firewall**: SSH, 80 and 443 stay
open and every other port closes. It stays off when ufw is already on, or with
`--no-firewall`. You change it in the panel under **Firewall**
([docs/runbooks/firewall.md](docs/runbooks/firewall.md)).

You can add `--harden-ssh` to allow SSH keys only right away; read
[step 7](#7-allow-ssh-keys-only) first.

### 3. Open the panel and create your account

The panel listens on `127.0.0.1:8470` only. From your computer, open a
tunnel and keep it open:

```sh
ssh -L 8470:127.0.0.1:8470 you@server
```

Then go to <http://localhost:8470>:

1. Paste the setup token and choose a username. If the token expired, get a
   new one on the server with `sudo -u keelhost keel bootstrap-token`.
2. Scan the QR code with your authenticator app (any TOTP app), or type the
   key the page shows.
3. Choose a password of at least 12 characters, enter the code from the app,
   and press **Create account**.
4. Save the recovery codes somewhere safe. They are shown only once, and each
   one signs you in once if you lose your phone.

After that, add a passkey (a fingerprint, a face, a phone or a security key)
under **Settings → Account security**. Then signing in takes your password and
one touch, with no code to type. Open the panel as `localhost`, not
`127.0.0.1`: passkeys need a host name. If you lose everything,
`sudo -u keelhost keel recover` on the server gets you back in; see the
[account runbook](docs/runbooks/account.md).

### 4. Server addresses and Cloudflare

Open **Settings**:

- **Server addresses**: the server's public IPv4 (and IPv6 if it has one).
  Deploys point each app's domains at these addresses through Cloudflare.
  Leave both empty to manage DNS yourself.
- **Cloudflare**: paste the API token (*Zone · DNS · Edit*, your zone only).
  Keelhost checks it with Cloudflare, then stores it encrypted.
- **Alert webhook** (optional): an HTTPS URL for Slack or Discord. Press
  **Send a test** to check it.
- **Public address** (optional): one name, such as `hooks.example.com`, where
  Git hosts and CI jobs can start a deploy. The panel itself stays closed to
  the internet.

Without a Cloudflare token, point an A record (and AAAA) for each domain at
the server before you deploy, so Caddy can get the certificate.

### 5. Deploy your first app

On the **Apps** page, fill in **New app**:

1. A name (lowercase letters, digits and dashes).
2. A source:
   - **Git repository**: an `https://` Git URL and the branch. Keelhost
     uses the `Dockerfile`, or finds out how to build an app for Node.js, Bun,
     Python or Go. The [Git runbook](docs/runbooks/git-builds.md#what-keelhost-finds-out)
     says how, and what you can set yourself.
   - **Git repository with a Dockerfile elsewhere**: the same, with the
     path of the Dockerfile and the port the app listens on.
   - **Static site from Git**: every file in the branch is served as is;
     nothing is built.
   - **Container image**, for example `nginxinc/nginx-unprivileged:alpine`
     with port `8080`.

   If the repository is private, tick **The repository is private** and paste
   an access token that can only read it. The
   [Git runbook](docs/runbooks/git-builds.md#private-repositories) says where
   to make one on GitHub, GitLab, Bitbucket and Forgejo.
3. One or more domains, for example `app.example.com`.
4. Optional: **Keep data in a volume**, with the path inside the container
   (for example `/data`) and the size in MiB. You can make it larger
   later, not smaller.

Press **Create**, open the app, and press **Deploy**. The deploy creates the
DNS records (with a Cloudflare token), pulls or builds the image, starts the
container, waits for it to answer, then adds the Caddy route, and Caddy gets
the certificate. Check it:

```sh
curl -sI https://app.example.com
```

Environment variables, deployments and logs are on the app page. Values of
environment variables are hidden in the app's output, but secrets the app
prints in another form are not.
The **Settings** tab changes the source, port, limits and domains. New domains
apply right away, the rest on the next deploy. **Roll back** in Deployments
runs an earlier version again. The **Storage** page lists all volumes and
images, and deletes what you no longer need.
When a deploy fails, see [docs/runbooks/git-builds.md](docs/runbooks/git-builds.md)
for builds and [docs/runbooks/volumes.md](docs/runbooks/volumes.md) for
volumes.

### 6. Set up backups

Backups hold the panel's database (apps, domains, settings, users, audit
log, sealed secrets), the master key, a dump of each app's database and the
files in each app's volume. App images are not included: a deploy pulls or
builds them again.

1. Create a bucket and an access key that can only use that bucket.
2. On the **Backups** page, fill in the target: endpoint, bucket, a prefix
   per server (for example `vps-1`), region, the access key, and a
   repository password of at least 16 characters. **Store that password
   outside the server**: without it no backup can be restored.
3. Press **Save target**, then **Back up now**, and check that the run
   succeeds under **Recent runs**.
4. Under **Schedule**, tick **Back up once a day**, choose how many daily,
   weekly and monthly snapshots to keep, and press **Save schedule**.

To put the files of one app back, press **List app files** on the same page
and **Restore** next to the time you want. The app is down until its files
are in place.

To restore onto a new server, install Keelhost there without finishing the
setup page, then, over SSH as root:

```sh
set -a; . /root/keelhost-backup.env; set +a   # your KEELHOST_BACKUP_* settings
keel snapshots
keel restore latest            # download and check only
systemctl stop keelhost
keel restore latest --apply    # replace the database and master key
systemctl start keelhost
```

Then restore the files of each app on the **Backups** page, and deploy it.

Endpoints for R2 and S3, what goes in `keelhost-backup.env`, protecting
backups from a compromised server, and common errors:
[docs/runbooks/backups.md](docs/runbooks/backups.md).

### 7. Allow SSH keys only

Do this once you can log in with a key, with your provider's web console at
hand in case you lock yourself out.

```sh
sudo keel ssh status              # who can log in with a key
sudo keel ssh harden --dry-run    # what would change
sudo keel ssh harden
```

Keep that session open. From a **new** terminal, log in again with your key
and run:

```sh
sudo keel ssh confirm
```

If you don't confirm within 10 minutes (`--minutes N` to change it), or the
server restarts first, the old settings come back. `sudo keel ssh rollback`
undoes it at any time. The default `--root-login no` needs an account in the
`sudo` group with your key; use `--root-login prohibit-password` if you only
have root. The firewall also drops new SSH connections from an address that
opens more than 10 a minute. Details and how to get back in:
[docs/runbooks/ssh.md](docs/runbooks/ssh.md).

### Check the server

```sh
systemctl status docker keelhost-firewall caddy keelhost-helper keelhost
ss -ltnp        # app ports and 8470 only on 127.0.0.1
```

From another machine, a port scan should show only 22, 80 and 443 open.
The full list of checks is in [docs/runbooks/install.md](docs/runbooks/install.md#checks).

### Update

```sh
keel update --check       # is there a newer release?
sudo keel update
```

`keel update` checks the release's signature, installs it, and waits until the
panel answers again, which takes about a minute. Your apps keep running. If the
new version does not start, the old one comes back by itself, with its
database. `sudo keel update rollback` goes back later on. Details:
[docs/runbooks/update.md](docs/runbooks/update.md).

### Uninstall

From the directory of the release you installed (or unpack it again):

```sh
sudo packaging/installer/install.sh --uninstall           # keeps data
sudo packaging/installer/install.sh --uninstall --purge   # deletes data too
```

`--purge` asks again before it deletes app volumes. App containers keep
running; list them with
`docker ps -a --filter label=keelhost.managed=true` and remove them with
`docker rm -f`.

## The `keel` command

Run on the server over SSH. `keel help` prints the same list.

| Command | What it does |
| --- | --- |
| `keel bootstrap-token` | One-time token for first-account setup, valid 30 minutes. Run as `sudo -u keelhost`. |
| `keel recover` | One-time token to set a new password and authenticator when you are locked out, valid 30 minutes. Signs out every session and ends every API token. Run as `sudo -u keelhost`. |
| `keel gen-master-key` | Print a new random master key (the installer uses it). |
| `keel version` | Print the installed version. |
| `keel update [--check] [--version X.Y.Z] [--from DIR]` | Install a newer signed release (root); `--check` only looks. |
| `keel update rollback` | Go back to the version before the last update (root). |
| `keel snapshots` | List the off-site backups (root). |
| `keel restore [SNAPSHOT\|latest] [--apply]` | Download a backup and check it; with `--apply`, replace `state.db` and the master key (root, panel stopped). |
| `keel firewall status` | Show the firewall's rules and whether they are in use (root). |
| `keel firewall off` | Turn the firewall off from your provider's console; the rules are kept (root). |
| `keel firewall unblock ADDRESS` | Let an address that was blocked after failed SSH logins try again (root). |
| `keel firewall on` | Turn it on again. Works only while you are logged in over SSH (root). |
| `keel ssh status` | Show the SSH login settings and who can log in with a key. |
| `keel ssh harden [--root-login no\|prohibit-password] [--minutes N] [--dry-run]` | Key-only SSH logins, rolled back after N minutes (default 10) unless confirmed (root). |
| `keel ssh confirm` | Keep the hardened settings. Run it from a new SSH login (root). |
| `keel ssh rollback` | Remove the Keelhost SSH settings (root). |
| `keel ai off\|on\|status` | Turn every AI feature off at once, on again, or show its state. Run as `sudo -u keelhost`. |
| `keel mcp token` | Store the API token for your AI app. |
| `keel mcp` | Connect an AI app such as Claude; the app starts it over SSH. |

`keel lockdown` appears in `keel help` but is not
implemented yet.

`snapshots` and `restore` read the repository from `KEELHOST_BACKUP_ENDPOINT`,
`KEELHOST_BACKUP_BUCKET`, `KEELHOST_BACKUP_PREFIX`, `KEELHOST_BACKUP_REGION`,
`KEELHOST_BACKUP_ACCESS_KEY_ID`, `KEELHOST_BACKUP_SECRET_ACCESS_KEY` and
`KEELHOST_BACKUP_PASSWORD`.

## Documentation

- [docs/runbooks/](docs/runbooks/README.md): install, update, monitoring and
  alerts, the assistant, connecting Claude over MCP, the API for scripts, Git
  builds, backups and restore, volumes and images, SSH, the firewall, and the
  Caddy and port-scan spikes. Each one says what has and has not been tested.
- [docs/adr/](docs/adr/README.md): architecture decisions. Most are still
  `proposed`.
- [docs/threat-model/helper.md](docs/threat-model/helper.md): the root
  helper's threat model.
- [packaging/installer/README.md](packaging/installer/README.md): what the
  installer changes on the server.

## Development

Layout: `crates/` (libraries), `bins/` (`keelhost`, `keelhost-helper`,
`keel`, `keelhost-agent`), `apps/web` (SvelteKit SPA), `migrations/`,
`packaging/`, `tests/`, `fuzz/`, `docs/`, `xtask/`.

```sh
cargo build --workspace
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all -- --check
cargo xtask lint-arch                             # dependency rules between crates
cargo deny check                                  # licenses, advisories, sources
bun install && bun run build && bun run check     # web UI
```

Tests that need a Docker daemon, root, restic or an S3 server are marked
`#[ignore]` and say what they need; run them with `--ignored`. Fuzz targets
are in [fuzz/](fuzz/README.md).

CI (`.github/workflows/`):

- `ci`, on every pull request and on `main`: `cargo fmt`, clippy and
  `cargo test` (`rust`), `cargo xtask lint-arch` (`arch`), shellcheck on
  every `*.sh` (`shell`), and the web UI check and build (`web`; the
  generated API client must match `openapi.json`), and signing in with a
  virtual passkey device in Chrome (`browser`, `tests/e2e/browser/run.sh`).
- `security`, on every pull request, on `main` and nightly: `cargo deny`,
  `cargo audit` and semgrep.
- `release`, on a `v*` tag, and without signing on pull requests that change
  packaging or the updater: builds the archive, installs it on a throwaway
  machine, updates and rolls back between test versions, then signs it and
  drafts a GitHub release ([docs/runbooks/release.md](docs/runbooks/release.md)).
- `fuzz`, nightly: fuzzing of the helper's request and response parsers.

On a pull request each job runs only when the PR changes a file that job
reads, as mapped in `scripts/ci/changed-areas.sh`:

| Changed | Jobs that run |
| --- | --- |
| Only documentation (`*.md`, `docs/`, `LICENSE`) | none |
| Rust crates, `bins/`, `xtask/`, `migrations/`, Rust config | `rust`, `arch`, semgrep; also `browser` for what signs the owner in |
| `Cargo.toml` / `Cargo.lock` | the above, plus `cargo deny` and `cargo audit` |
| `apps/web/`, `package.json`, `bun.lock` | `web`, `browser` (and `arch` for `apps/web/src/`), semgrep |
| `*.sh` | `shell`, semgrep |
| `tests/` (outside `tests/e2e/`), `packaging/` | `rust`, semgrep |
| `packaging/installer/` | the above, plus `shell` |
| A workflow, `scripts/ci/`, or a path the script does not know | everything |

Skipped jobs show as skipped, which GitHub counts as passed. Pushes to
`main` and the nightly security run always run everything.

## Contributing

Issues and pull requests are welcome. The project is early, so please open
an issue before a large change, and:

- Read [CLAUDE.md](CLAUDE.md): its crate dependency rules and hard rules
  (no `unsafe`, no `unwrap` outside tests, no shell commands or free-form
  paths in any operation, no secrets in logs) apply to everyone.
- Use [Conventional Commits](https://www.conventionalcommits.org/)
  (`feat(helper): ...`, `fix(api): ...`).
- Commits and pull requests carry no AI co-author trailer or "Generated
  with" line. `.claude/settings.json` turns this off for Claude Code, and
  `git config core.hooksPath scripts/git-hooks` enables a `commit-msg` hook
  that removes such lines from any tool.
- Fill in the pull request template, including the threat-model questions
  when you touch the helper, the protocol, auth, secrets, networking or
  packaging. Changes to the helper or the protocol need a test in
  `tests/security/`.
- Write an ADR in `docs/adr/` for an architecture decision.

## Security

Please report vulnerabilities privately with GitHub's
**Report a vulnerability** button on the Security tab, not in a public
issue. See [SECURITY.md](SECURITY.md).

## License

Keelhost is free software under the [GNU General Public License, version
3](LICENSE) (`GPL-3.0-only`). You may use, change and sell it. If you give a
changed version to others, you give them its source under the same license.
Why this one: [ADR-0002](docs/adr/0002-lisensi.md).

Each release lists the software it contains, with its licenses, in
`THIRD-PARTY-LICENSES.txt`.
