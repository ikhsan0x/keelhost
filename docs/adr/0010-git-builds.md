# ADR-0010: Building apps from Git (Dockerfile and static sites)

- Status: proposed
- Date: 2026-12-17
- Decision maker: Kevin

## Context

MVP P0 needs two more app sources besides a ready-made image: a Git
repository with a Dockerfile, and a static site from Git. Both need code
from the internet on the server and an image built from it. The panel runs
as an unprivileged user with no Docker access; only the root helper talks to
Docker, through typed operations (ADR-0001, ADR-0007). A build is the most
dangerous thing the panel asks for so far: it runs someone else's
instructions on the host's Docker daemon.

## Options

1. **The helper clones and builds.** Simple, but puts `git`, TLS, DNS and a
   tar writer inside the root process. Any bug in that code runs as root.
2. **The panel clones, the helper only builds from a file.** The panel
   (non-root, sandboxed by systemd) does all network and parsing work and
   writes a tar file. The helper opens that one file and streams it to
   Docker's build endpoint with options it fixes itself.
3. **Docker clones (`remote=` on `/build`).** No clone code at all, but the
   daemon then fetches any URL, on the host network, as root. Refused.
4. **BuildKit (`version=2`).** Better caching and secrets, but it needs a
   session protocol (gRPC over the hijacked HTTP connection) that a small,
   audited client cannot speak. Not now.

## Recommendation

Option 2 with the classic builder (`version=1`):

- **Clone (panel).** Only `https://` URLs on public DNS names, no
  credentials, no option-like branches. The panel resolves the host itself,
  refuses the clone if any address is not public, and pins Git to the
  address it checked (`http.curloptResolve`), so DNS cannot be switched to
  an internal address between the check and the clone. Git runs with a
  cleared environment, no system or global config, `protocol.allow=never`
  except https, no redirects, no hooks, no submodules, no LFS smudge,
  `transfer.fsckObjects`, a depth-1 single-branch clone and a time limit.
- **Package (panel).** A deterministic tar (uid/gid 0, mtime 0) of the
  checkout without `.git`. Symlinks and special files are skipped, not
  followed, and counted in the build log. Limits: 512 MiB and 100 000 files.
- **Dockerfile check (panel).** Refuses `ADD` from a URL or `git@`, any `$`
  in `ADD` sources, `FROM` or `--from`, `FROM` flags other than
  `--platform`, a non-default escape directive, `ONBUILD`, and anything but
  `ARG` before the first `FROM`. `FROM` must be `scratch`, an earlier stage
  or an image name that parses and is not one of our build names.
- **Static sites.** No Dockerfile from the repository: the panel adds a
  generated one (`caddy:2-alpine` serving the files on port 8080) and a
  `.dockerignore` for itself. Dotfiles
  except `.well-known` are left out.
- **Build (helper, `docker.build_image`).** The request names the app, the
  build number, the Dockerfile path inside the context and memory/CPU
  limits. The helper derives the context path `<build dir>/<app>/<build>.tar`,
  opens it with `openat2` (no symlinks, no magic links), and checks the open
  file: regular, owned by an allowed panel UID, one link, at most 512 MiB.
  The `/build` query is fixed: tag `keelhost.invalid/<app>:b<build>`,
  Keelhost labels, `networkmode=kh-net-<app>` (the app's own network, which
  the host firewall already keeps away from the host and the metadata
  address), memory and swap equal, a CPU quota, `rm`, `forcerm`, `pull`.
  There is no field for build args, `remote`, extra hosts, privileged
  networks or targets.
- **Run.** The helper returns `keelhost.invalid/<app>@<image id>`. An app may
  run only images built for it, and the helper never pulls a
  `keelhost.invalid` name, so nothing from outside can pose as a build.
  After creating the container, the helper checks that it really runs that
  image ID.
- **Concurrency.** Builds take a separate lock from other operations, so a
  long build does not block deploys, health checks or stats.

## Decision

(Filled in when the status becomes `accepted`.)

## Consequences

- Only public repositories for now. Private repositories need a deploy key
  or token, which is a secret the panel would have to hand to Git; that is
  a later ADR.
- No HTTP proxy support for clones.
- Symlinks in a repository are dropped. A project that relies on them will
  build differently than on a laptop; the build log says how many were
  skipped.
- Base images are pulled by the daemon on the host network. The pull goes
  only to names that pass `ImageRef`, but `ONBUILD` triggers inside a base
  image can still make the builder fetch from that image's instructions.
  `ONBUILD` in the repository's own Dockerfile is refused; in base images it
  is a residual risk, documented in the threat model.
- The classic builder is deprecated upstream. If Docker removes it, builds
  must move to BuildKit (or an external builder such as `buildah` run by
  the helper), with a new ADR.
- `RUN` steps can reach the internet through the app's network. That is
  needed for package installs and is the same access the app itself has.
