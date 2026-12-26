# Runbook: update Keelhost

`sudo keel update` installs the newest release over the one that runs. Your
apps keep running and stay reachable; only the panel is away, for about a
minute. How it works and why: [ADR-0024](../adr/0024-releases-and-updates.md).

## Update

```sh
keel update --check     # is there a newer release? changes nothing
sudo keel update
```

It downloads the release, checks its signature and checksum, saves the
version that runs now, installs the new one, and waits until the panel
answers. If it does not come up, the old version goes back by itself, with
its database.

You can close the terminal while it runs: the update goes on in the systemd
unit `keelhost-update`. Its log is `/var/lib/keelhost-releases/update.log`.

| Option | What it does |
| --- | --- |
| `--check` | Only says whether a newer release exists. |
| `--version 1.2.3` | Installs that release instead of the newest. It must be newer than the one that runs. |
| `--from DIR` | Takes the release from a directory instead of GitHub, for a server without access to it. `DIR` holds the `.tar.gz`, `SHA256SUMS` and `SHA256SUMS.sig` of one release. |

It needs about 600 MB free in `/var`, plus the size of the panel's databases.

Docker restarts only when a release changes Docker's configuration, and Caddy
only when it changes Caddy. App containers survive both, but HTTPS is away for
a few seconds while Caddy restarts.

## Go back

```sh
sudo keel update rollback
```

This puts back the version from before the last update. It works once, until
the next update.

If the update changed the structure of the panel's database, the database
from before the update comes back too, and the panel forgets what you changed
since: apps, domains and settings made after the update. Containers of such
apps keep running, but the panel no longer knows them. The newer database
stays in `/var/lib/keelhost` as `state.db.before-rollback-<time>`. If the
structure did not change, nothing is lost.

API tokens come back as they were too, also ones you revoked after the update:
look at **Settings → API access** and revoke them again.

Going back to a version from before the [host firewall](firewall.md) turns
the firewall off, because that version could not change its rules. They are
kept, and come back with the next update.

## If something goes wrong

- **"the last update did not finish"**: the server restarted, or lost power,
  in the middle. Run `sudo keel update rollback`, then update again.
- **"the release signature is not valid"**: do not install that release by
  hand. Try again in a few minutes, since a release may have been published
  between two downloads. If it stays, please report it
  ([SECURITY.md](../../SECURITY.md)).
- **"going back failed too"**: look at `journalctl -u keelhost -u
  keelhost-helper`, then run `sudo keel update rollback` again. The saved
  version is in `/var/lib/keelhost-releases/previous`.
- **`keel update` is an unknown command**: the server runs a version from
  before the first release. Install the release over it with its
  `packaging/installer/install.sh`; data and master key are kept.

## What was tested

`tests/e2e/update/run.sh` installs a test version on a machine with systemd,
updates it, rolls back, cuts the connection in the middle, and tries a
version whose panel does not start. The release workflow runs it on a
throwaway GitHub machine for every change to packaging or the updater.

Not tested for real yet: an update downloaded from a published GitHub release,
Debian 12, and a power cut during an update.
