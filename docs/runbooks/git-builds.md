# Runbook: apps built from Git

Applies to apps whose source is "Git repository with a Dockerfile" or
"Static site from Git" (ADR-0010).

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

## A build failed

- **"only https:// Git URLs are supported" / "invalid Git URL"**: the source
  must be a public `https://` URL with no user name or token in it.
- **"resolves to a private or reserved address"**: the host name points at a private,
  loopback or metadata address. Builds never clone from those.
- **"git failed"**: wrong branch name, a private repository, or the Git
  host is down. Private repositories are not supported yet.
- **A Dockerfile check error** (for example "ADD from a URL is not
  allowed" or "ONBUILD is not supported"): the Dockerfile uses something the
  panel refuses (`ADD` from a URL, `ONBUILD`, a variable in `FROM`). Download files in a `RUN` step instead, and write base images out
  in full.
- **The build log ends in an error from a `RUN` step**: the project itself
  failed to build. Reproduce it locally with
  `docker build --network=bridge --memory=1g .`.
- **Build timed out**: the helper stops a build after 20 minutes. Raise the
  app's memory limit, or build a smaller image.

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
with. The tab shows when it last looked and why that failed.

- **A new commit is not deployed**: it was tried once and failed (see
  Deployments), the app is stopped, or another job is under way. Press
  **Redeploy** to try the same commit again.
- **After a rollback** the app stays on the old version until the next commit.
- Each deploy leaves a build behind; see the note on old builds above and
  watch the disk.
