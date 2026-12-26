# Runbook: publish a release

For the maintainer. A release is built, tested and signed by
`.github/workflows/release.yml` when a tag `v1.2.3` is pushed. The workflow
stops at a draft; publishing it is your click. The design is in
[ADR-0024](../adr/0024-releases-and-updates.md).

## Once, before the first release

1. **Make the release key**, on your own computer:

   ```sh
   ssh-keygen -t ed25519 -C keelhost-release -f keelhost-release
   ```

   Press Enter twice when it asks for a passphrase: the workflow cannot type
   one. `ssh-keygen -y -f keelhost-release` must print the public key without
   asking for anything. If it asks, remove the passphrase with
   `ssh-keygen -p -f keelhost-release`; the public key stays the same.

   `keelhost-release` is the private key. Keep a copy in your password
   manager: without it you cannot sign an update that existing servers
   accept. Never commit it or send it to anyone.

2. **Give GitHub the private key**: repository Settings > Environments > New
   environment, named `release`.
   - Required reviewers: yourself. Every release then waits for your approval
     before anything is signed.
   - Deployment branches and tags: only tags `v*`.
   - Environment secrets, not repository secrets: `KEELHOST_RELEASE_KEY`,
     with the whole content of the file `keelhost-release`.

3. **Commit the public key**: add one line to
   `packaging/release/release-keys`, with the content of
   `keelhost-release.pub` at the end:

   ```
   keelhost-release namespaces="keelhost-release" ssh-ed25519 AAAA... keelhost-release
   ```

   The first key is there since 2026-12-26. To see whether the file you kept
   is that key, compare `ssh-keygen -lf keelhost-release` with the
   fingerprint in `release-keys`.

4. Recommended: Settings > Rules, a tag ruleset for `v*` so that only you can
   create, move or delete those tags.

## Every release

1. On a branch: `packaging/release/set-version.sh 0.2.0`, commit, open a pull
   request. Its `release` checks build the archive, install it, and update
   and roll back between test versions. Merge it.
2. Tag the merge commit and push the tag. The tag is public at once.

   ```sh
   git switch main && git pull
   git tag v0.2.0 && git push origin v0.2.0
   ```

3. Actions > release: when the tests passed, approve the `release`
   environment. The workflow signs and creates a draft release.
   If a job stops with "this GitHub machine uses port 443 itself", choose
   **Re-run failed jobs**: it then gets another machine.
   If signing stops because of the key, correct the secret and choose
   **Re-run failed jobs** too. The tag can stay.
4. Releases > the draft: read the notes, then **Publish release**. From then
   on `keel update` finds it. Do not mark it as a pre-release: servers look
   at the newest normal release.

To take back a bad release, publish a fixed one with a higher version.
Servers never go to a lower version by themselves, and deleting a release does
not reach a server that already installed it.

## Change the key

Every server trusts the keys that its own version was built with. So a
change takes two releases:

1. Make a new key and add its line to `release-keys`, keeping the old line.
   Publish a release, still signed with the **old** key.
2. When servers had time to install that one, put the new key into
   `KEELHOST_RELEASE_KEY`, remove the old line, and publish the next release.
   Say in its notes that a server older than the release of step 1 has to
   run `sudo keel update --version <release of step 1>` first.

If the old key was stolen, do both steps right after each other and announce
it: a server trusts the stolen key until it runs the second release.

If the key is lost, servers cannot update with `keel update` any more. Their
owners must install the next release by hand with its `install.sh`.

## Build a release on your own machine

```sh
(bun install --frozen-lockfile && bun run build)
packaging/caddy/build-caddy.sh dist/
cargo build --release --locked -p keelhost -p keelhost-helper -p keel
cp target/release/{keelhost,keelhost-helper,keel} dist/ && cp -R apps/web/build dist/web
packaging/release/pack.sh dist release
```

`release/` then holds the archive, the SBOM and `SHA256SUMS`. Build on
Debian 12 if it has to run there: programs built on a newer system need its
newer glibc.
