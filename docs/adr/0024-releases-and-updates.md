# ADR-0024: Signed releases and updating a server

- Status: proposed
- Date: 2026-12-26
- Decision maker: Kevin

## Context

Until now a user built the binaries with Rust, Bun and Go before installing,
and there was no way to update a server except by hand. Both are needed
before anyone else can use Keelhost, and both are dangerous: whoever can
publish a release, or slip one into an update, gets root on every server.

An update must also be safe to try. The panel, the helper, the web UI, the
systemd units and the database schema belong together (ADR-0019), an older
panel refuses a newer database, and nobody should lose their apps because a
new panel does not start.

## Options

How a server knows that a release is genuine:

1. **Checksums only.** Protects against broken downloads, not against
   someone who can replace the files.
2. **Sigstore keyless signatures.** No key to keep, and a public log. But
   checking one needs `cosign` (over 100 MB) or a large crate on the server,
   network access to Sigstore's roots, and trust in every workflow run of
   the repository.
3. **An Ed25519 key built into `keel`, checked with `ssh-keygen -Y verify`.**
   No new program or crate: every server that can be reached over SSH has
   `ssh-keygen`. One key to keep safe.

Who installs an update:

- A. The panel, through a new helper operation. Then a compromised panel can
  ask root to install something.
- B. An apt repository. Fits Debian and Ubuntu, but needs a second key and
  hosting, and apt cannot go back when a service does not start.
- C. `keel update`, run by the owner as root over SSH.

## Recommendation

Option 3 for the signature that counts, with option 2 next to it as a public
record of which commit and workflow run built a release. Option C for the
update.

**A release** is `keelhost-<version>-linux-amd64.tar.gz`, its SBOM,
`SHA256SUMS`, and `SHA256SUMS.sig`, an SSH signature in the namespace
`keelhost-release`. The archive holds the programs, the web UI, the
installer with everything it needs, the runbooks and the licenses. The
release workflow builds it on Debian 12, installs it on a real machine,
updates and rolls back between test versions, and only then signs. The key
is a secret of a GitHub environment that asks a person for approval, and the
workflow only makes a draft: a person publishes it.

**`keel update`** checks the signature with the keys in
`packaging/release/release-keys`, which are compiled in, then the checksum,
and takes the version from the signed file name. It refuses everything that
is not newer, so an attacker cannot bring back a fixed hole by serving an old
release. Downloads go to a directory only root can enter
(`/var/lib/keelhost-releases`), not to the panel's own state directory.

**The new release's `keel` does the installing**, so a mistake in the
procedure can be fixed in the release that needs it. It copies every file the
installer writes (`packaging/installer/managed-paths`), stops the panel and
the helper, copies both databases, and runs the new installer with
`--update`. App containers and Caddy keep running; Docker and Caddy restart
only when their own files changed. Then the panel must answer with the new
version and every service that ran before must run. Otherwise everything goes
back, databases included.

It runs in its own systemd unit, so a dropped SSH connection does not stop it
halfway. After a power cut in the middle, a marker file makes the next
`keel update` ask for a rollback first.

**`keel update rollback`** goes back one version later on. It keeps today's
database when the update did not change its structure. Otherwise it restores
the copy, because the older panel cannot read the newer one, and keeps the
newer file next to it.

## Decision

(Filled in when the status becomes `accepted`.)

## Consequences

- Losing the key means that servers must be updated once by hand; a stolen
  key can sign releases until servers got one that no longer lists it. How to
  change it: `docs/runbooks/release.md`.
- The file names, the archive's layout, `keel version` and
  `keel update apply DIR` cannot change without breaking updates from older
  versions.
- When `install.sh` writes a new file, it must be added to `managed-paths`;
  a test in CI fails until it is.
- A server does not notice a new release by itself, and nothing hides from
  it that updates are being withheld. `keel update --check` is manual for now.
- Only amd64 is built. The names already leave room for arm64.
