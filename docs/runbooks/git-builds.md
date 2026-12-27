# Runbook: apps built from Git

Applies to apps whose source is "Git repository" (ADR-0032), "Git repository
with a Dockerfile elsewhere" or "Static site from Git" (ADR-0010), public or
private (ADR-0020).

## What a deploy does

1. The panel clones the branch (depth 1) into
   `/var/lib/keelhost/checkouts/` and records the commit on the deployment.
2. It writes a tar of the files to
   `/var/lib/keelhost/builds/<app>/<deployment>.tar` and deletes the
   checkout.
3. The helper builds the image on the app's own Docker network, with the
   deployment's memory and CPU limits, then the tar is deleted.
4. The container starts from the built image ID, the health check runs and
   Caddy switches traffic, as for image deploys.

The deployments table on the app page shows the commit, and **Build log**
shows the last lines of the build output.

## What Keelhost finds out

For the source **Git repository**, the first of these that is in the app's
folder decides:

1. **`Dockerfile`**: it is used as it is. The app has to listen on the port
   of its first `EXPOSE` line, or on 8080 without one.
2. **`go.mod`**: an app for Go. It builds the program in the folder, or the
   one in `cmd`. If there are several, enter the folder of one, such as
   `cmd/server`. In a start command of your own the program is called `app`,
   for example `app` and `serve`.
3. **`requirements.txt`, `pyproject.toml` or `Pipfile`**: an app for Python.
   - The packages are installed with uv, Poetry, PDM, Pipenv or pip, by the
     lock file that is there. Pin the versions if you use
     `requirements.txt`.
   - The version of Python comes from `.python-version` or
     `requires-python`, otherwise it is 3.13.
   - It starts the `web` line of a `Procfile`, or finds a Django project, a
     line such as `app = FastAPI()` or `app = Flask(__name__)`, a Streamlit
     page, or a `main.py`. Uvicorn or Gunicorn is added if it is missing.
   - Django: migrations do not run by themselves. Make a scheduled task with
     `python`, `manage.py` and `migrate` on a line each, and press **Run now**
     after a deploy that needs it.
4. **`package.json`**: an app for Node.js or Bun.
   - The package manager is that of the `packageManager` field or of the lock
     file: npm, pnpm, Yarn or Bun. Commit the lock file.
   - The version of Node.js comes from `.nvmrc`, `.node-version` or `engines`,
     otherwise it is the newest LTS version.
   - It runs the `build` script, then the `start` script. Without a `start`
     script it uses what the framework needs, or a file such as `server.js`.
   - If the build only makes pages, as with Vite or Astro, they are served
     without Node.js.
5. **`index.html`**: the files are served as they are.

The first lines of the **Build log** say what was found:

```
note: found Next.js with Node.js 26, pnpm 9
note: it starts with `next start` and has to listen on port 3000, which is also in the PORT variable
```

If it is wrong, open **Build settings** in the app's Settings tab:

- **Folder of the app**, for a repository with several, such as `apps/web`.
- **Build command** and **Start command**, one argument per line. There is no
  shell: for a line with `&&`, make a script in `package.json` and run that.
- **Port**, only for an app that ignores the `PORT` variable.

Good to know:

- The app has to listen on `0.0.0.0`, not on `localhost`. `HOST` is set to
  that for the frameworks that read it.
- `PORT` is always the port Keelhost looks for the app on. A variable of that
  name in the Environment tab is not used.
- It cannot write next to its own files, only to `/tmp` and to its volume.
- The variables of the Environment tab are there when the app runs, not
  while it is built. Settings that a front end takes in at build time
  (`VITE_*`, `NEXT_PUBLIC_*`) belong in a file such as `.env.production` in
  the repository. They are public anyway: every visitor gets them.
- SvelteKit needs `@sveltejs/adapter-node` or `adapter-static`.
- The first deploy installs the dependencies. The next ones reuse them until
  the lock file, or a file such as `package.json` or `go.mod`, changes.

## Private repositories

Make an access token on the Git host that can only read this one
repository, then give it to the app: tick **The repository is private** in
**New app**, or use **Private repository** in the app's Settings tab. The
panel tries the token on the branch first and saves it only if the host lets
it in.

| Host | Where to make the token | User name |
| --- | --- | --- |
| GitHub | Settings, Developer settings, Personal access tokens, Fine-grained tokens. Resource owner: who owns the repository. Repository access: only this repository. Permissions: Contents, Read-only. An organization may have to approve it first. | leave empty |
| GitLab | The project's Settings, Repository, Deploy tokens. Scope: `read_repository`. | the one GitLab shows with the token |
| Bitbucket | The repository's Settings, Security, Access tokens. Permission: Repositories, Read. | leave empty |
| Gitea, Forgejo | Your user settings, Applications. Scope: `read:repository`. Newer Forgejo versions can limit it to specific repositories; elsewhere it covers every repository the account can read. | leave empty |

Good to know:

- Tokens expire; GitHub suggests 30 days. Deploys, and automatic deploys,
  fail from then on. Save a new token under **Private repository**; it
  replaces the old one.
- The token is stored encrypted, is never shown again and is sent only to
  the host it was saved for. If you change the source to another host, the
  token is deleted.
- **Remove token** deletes it here. Revoke it on the Git host too.
- To test the whole path with a repository of your own, see the comment on
  `a_real_private_repository` in
  `crates/kh-deploy/src/source/access/tests.rs`.

## A build failed

- **"Keelhost cannot tell how to build this repository"**: the folder has
  none of the files above. The message names folders that do; enter one
  under **Build settings**.
- **"this looks like a … project, which Keelhost cannot build by itself
  yet"**: add a Dockerfile.
- **"cannot tell how to start this app"**: add a `start` script to
  `package.json`, or enter a start command.
- **"it was stopped, most likely because it needed more than the 1024 MiB"**:
  a build gets 1 GiB of memory, whatever the app's own limit is. Build the
  image elsewhere, for example with GitHub Actions, and deploy it as a
  **Container image**.
- **The install fails with "lock file" or "frozen" in the log**: the lock
  file does not fit `package.json`. Run the install on your computer and
  commit the lock file.
- **"did not answer on its port"** after a good build: compare the port in
  the first lines of the build log with the one the app's own log names.
- **"only https:// Git URLs are supported" / "invalid Git URL"**: the source
  must be an `https://` URL. SSH addresses (`git@...`) do not work.
- **"a Git URL may not contain a user name or token"**: enter the token under
  **Private repository** instead.
- **"did not let Keelhost read the repository"**: the repository is private
  and has no token here, or the URL is wrong. Hosts do not say which.
- **"did not accept the access token"**: it expired, was revoked, or does not
  cover this repository. On GitHub, check that the token lists the
  repository and that the organization approved it.
- **"redirects this URL"**: the repository was renamed or moved, or the URL is
  short. Copy the clone URL from the host; GitLab's ends in `.git`.
- **"resolves to a private or reserved address"**: the host name points at a private,
  loopback or metadata address. Builds never clone from those.
- **"git failed"**: wrong branch name, or the Git host is down.
- **A Dockerfile check error** (for example "ADD from a URL is not
  allowed" or "ONBUILD is not supported"): the Dockerfile uses something the
  panel refuses (`ADD` from a URL, `ONBUILD`, a variable in `FROM`). Download files in a `RUN` step instead, and write base images out
  in full.
- **The build log ends in an error from a `RUN` step**: the project itself
  failed to build. Reproduce it locally with
  `docker build --network=bridge --memory=1g .`.
- **Build timed out**: the helper stops a build after 20 minutes. Build a
  smaller image, or build it elsewhere and deploy it as a container image.

Symlinks in the repository are skipped; the build log says how many. A
project that needs them must replace them with real files.

## Disk space

Built images stay on the server like pulled ones. Old builds of an app are
tagged `keelhost.invalid/<app>:b<deployment>`. To see them:

```
docker image ls 'keelhost.invalid/*'
```

Automatic cleanup of old builds is not in this version.

## Automatic deploys

The switch is in the app's Settings tab. While it is on, the panel asks for
the branch's newest commit every 5 minutes and deploys one it has not dealt
with. The tab shows when it last looked and why that failed. To deploy right
after a push instead, add a webhook: see [deploy-on-push.md](deploy-on-push.md).

- **A new commit is not deployed**: it was tried once and failed (see
  Deployments), the app is stopped, or another job is under way. Press
  **Redeploy** to try the same commit again.
- **After a rollback** the app stays on the old version until the next commit.
- Each deploy leaves a build behind; see the note on old builds above and
  watch the disk.
