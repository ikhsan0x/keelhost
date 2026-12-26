# ADR-0032: Building a repository without a Dockerfile

- Status: proposed
- Date: 2026-12-26
- Decision maker: Kevin

## Context

An app from Git needs a Dockerfile or has to be a site that is served as it
is (ADR-0010). Most projects have neither: they have a `package.json`, a lock
file and a start script, and hosts such as Railway work out the rest. The
owner should be able to enter a repository and press **Deploy**.

What the detection has to work with:

- The helper builds with Docker's classic builder, 1 GiB of memory and one
  CPU, on small servers.
- An app runs without root, on a read-only file system with only `/tmp`
  writable, 64 MiB of it, without permission to run programs from there.
- The cleanup of ADR-0031 removes images without a name after a deploy.
- A repository is not trusted. What it says must not become an instruction
  of a Dockerfile that Keelhost writes.

## Options

1. **Railpack or Nixpacks.** They know many languages. Railpack needs
   BuildKit, and so a change of the root helper, plus its own images.
   Nixpacks is in maintenance and downloads Nix for every build.
2. **Cloud Native Buildpacks.** Large builder images, and a lifecycle of
   their own that wants access to Docker, which no build gets here.
3. **The panel writes a Dockerfile** from what it finds, as it does for a
   static site. No change in the helper, no other images than the official
   ones, and only the languages it was taught.

## Recommendation

Option 3 now. Option 1 stays open for later: it would replace what writes
the Dockerfile, not how an app is set up.

### A new source

`git_auto` is a Git repository and branch, plus four settings that are all
empty at first: the folder of the app, a build command, a start command and
a port. Commands are a program and its arguments, as in ADR-0018, not lines
for a shell. The other sources stay as they are.

### The order

In the app's folder, the first that fits:

1. `Dockerfile`: used after the usual check. The folder is the build context.
2. `package.json`: Node.js or Bun, below.
3. `index.html`: the files are served as they are.
4. Otherwise the deploy fails and says what was looked for, which language
   it seems to be, or in which folders an app was found.

Nothing of the repository runs to find this out. The panel only reads files,
with a size limit, and never through a symbolic link.

### Node.js and Bun

- **Package manager:** the `packageManager` field, then the lock file (pnpm,
  Bun, Yarn, npm). Yarn 2 and later works with and without `node_modules`.
  With a lock file the install is strict; without one the build log warns.
- **Versions:** `.node-version`, `.nvmrc`, `.tool-versions`, `mise.toml`,
  Volta, `devEngines`, then `engines`; `.bun-version` and `engines` for Bun.
  Otherwise the newest LTS line of Node.js, Bun 1, and the pnpm line that
  fits the lock file. The images are `node:<version>-slim` and
  `oven/bun:<version>-slim`. A Bun project gets Node.js as well when its
  tools need it.
- **Build:** the `build` script, or what the framework needs. In a
  monorepo the packages the app uses are built first, by Turborepo if the
  repository has it.
- **Start:** the start command in the settings, the `start` script unless it
  is a development server, what the framework needs, `main`, then a file
  such as `server.js` or `src/index.ts` (Bun). A script runs without the
  package manager, which would stay in memory and keep the stop signal from
  the app.
- **Files only:** if nothing starts and the build makes pages (Vite, Astro,
  Docusaurus, Angular and others), Caddy serves them on port 8080. An app of
  one page gets that page for addresses that are no file.
- **Port:** the one in the settings, one written into the start command, or
  3000. It is set as `PORT` for the app, over a variable of that name that
  the owner made, and written down as the app's port after the build. A
  Dockerfile counts with its first `EXPOSE`, or 8080.

### The Dockerfile it writes

One stage, in this order: base image, package manager, `COPY deps/`, install,
`COPY app/`, build, `USER 1000:1000`, `CMD`. `deps/` holds only what an
install reads: the lock file, its settings, patches, and each `package.json`
without its scripts. So a new commit that changes no dependency reuses the
installed ones.

One stage, because the usual two would lose exactly that: the first stage is
an image without a name, which the cleanup after a deploy removes. The price
is a larger image, with the development dependencies in it.

If an install fails, it is tried once more with a compiler, Python and Git,
which a few packages need and the slim images lack.

### Keeping the repository out of the instructions

- Shell text in the Dockerfile is fixed in Keelhost's code. The type that
  writes it takes nothing else.
- Versions are parsed into numbers before they become an image tag.
- Folders pass the same check as the path of a Dockerfile.
- Everything else (script text, commands, package names) goes in as a JSON
  list, where no character can end the instruction.
- The result goes through the check of ADR-0010 like any other Dockerfile.

What a script of the repository does when it runs is up to the repository, as
with a Dockerfile, within the limits of a build and of a container.

## Decision

(Filled in when the status becomes `accepted`.)

## Consequences

- The app's variables are not there during a build. A front end that takes
  its settings from them at build time (`VITE_*`, `NEXT_PUBLIC_*`) has to
  bring them in the repository, for example in `.env.production`. Private
  package registries that need a token do not work yet.
- Installs that need a compiler take longer on each change of a dependency.
- pnpm installs one package at a time. Up to version 11 it otherwise needs
  more than the 1 GiB a build gets, for a new Next.js app 1.2 GiB.
- Frameworks change. When one starts in a new way, its entry in the code has
  to follow; until then the owner enters the start command.
- The newest LTS line is a constant in the code and changes with a release
  of Keelhost. An app without a version of its own then moves with it on its
  next deploy.
- Python and Go follow in a second step. PHP, Ruby, Java and others need a
  Dockerfile.
