# Runbook: apps built from Git

Applies to apps whose source is "Git repository with a Dockerfile" or
"Static site from Git" (ADR-0010), public or private (ADR-0020).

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
with. The tab shows when it last looked and why that failed. To deploy right
after a push instead, add a webhook: see [deploy-on-push.md](deploy-on-push.md).

- **A new commit is not deployed**: it was tried once and failed (see
  Deployments), the app is stopped, or another job is under way. Press
  **Redeploy** to try the same commit again.
- **After a rollback** the app stays on the old version until the next commit.
- Each deploy leaves a build behind; see the note on old builds above and
  watch the disk.
