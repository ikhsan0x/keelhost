# ADR-0013: Hardening SSH without locking the owner out

- Status: proposed
- Date: 2026-12-18
- Decision maker: Kevin

## Context

The blueprint asks for key-only SSH with `PermitRootLogin no` and a rate
limit on new connections, "applied only after a login with the new key is
verified in a second session", with a dry run and a rollback, "because a
wrong SSH configuration can lock the owner out of the server". SSH is also
the only way into the panel (an `ssh -L` tunnel to 127.0.0.1:8470), so
losing SSH means losing the panel. The helper must never touch `/etc/ssh`:
the panel and the helper cannot change how the owner logs in.

Supported hosts are Ubuntu 24.04 (OpenSSH 9.6, `ssh.socket` activation,
`Include /etc/ssh/sshd_config.d/*.conf` first in `sshd_config`) and
Debian 12 (OpenSSH 9.2, `ssh.service`, the same `Include` line). Cloud
images often ship `50-cloud-init.conf` with `PasswordAuthentication yes`.

## Options

1. **Edit `sshd_config` in place.** Fragile across package upgrades and
   hard to undo exactly.
2. **A drop-in file, applied at once.** Easy to undo, but a mistake (no key
   for the account the owner uses, a provider image that disables the
   drop-in directory) locks the owner out with no way back but the
   provider's console.
3. **A drop-in file with checks before, a timer that undoes it, and a
   confirmation that proves a new login works.** Same file as option 2,
   plus a dead man's switch.
4. **Leave SSH to the owner and only document it.** No risk of lockout, but
   most owners never do it and keep password logins open.

## Recommendation

Option 3, as an admin command run by the owner over SSH: `keel ssh`. The
panel cannot start it and the helper has no operation for it.

- **`keel ssh status`** shows whether the Keelhost settings are applied,
  password and root login as sshd reports them (`sshd -T`), what differs
  from the hardened settings, and which accounts can log in with a key.
- **`keel ssh harden [--root-login no|prohibit-password] [--minutes N]
  [--dry-run]`** (root, N from 2 to 60, default 10):
  1. Refuses while an earlier change waits for confirmation.
  2. Reads the accounts with a login shell from `/etc/passwd` and counts
     keys in each one's `AuthorizedKeysFile` (as `sshd -T` reports it).
     With `--root-login no` (the default) it needs an account other than
     root, in `sudo`, `admin` or `wheel`, with at least one key; with
     `prohibit-password`, root or such an account with a key. Otherwise it
     stops and says how to add one.
  3. Writes `/etc/ssh/sshd_config.d/10-keelhost.conf`. sshd keeps the first
     value it reads, and the drop-ins are read in name order before the
     rest of `sshd_config`, so `10-` wins over `50-cloud-init.conf`.
  4. Runs `sshd -t`, then `sshd -T`, and checks that every setting is in
     effect. Another file that sets an option first (for example a
     `05-*.conf`, or a `Match` block) shows up here: the file is removed
     and the command says which option and what it was.
  5. Arms `systemd-run --unit=keelhost-ssh-rollback --on-active=N min ...
     keel ssh rollback`, then records `/etc/keelhost/ssh-harden.pending`
     (0600: the boot id, the time just before the reload in clock ticks
     since boot, the root-login choice), then reloads sshd with
     `systemctl try-reload-or-restart ssh.service`. Any failure on the way
     removes the file again and reloads.
- **`keel ssh confirm`** (root) works only from an SSH login whose nearest
  `sshd`/`sshd-session` ancestor process started after the reload, on the
  same boot. Such a login was authenticated under the new settings, so it
  proves the owner can still get in. It stops the timer, checks `sshd -T`
  once more and removes the marker. The session that ran `harden`, a
  console, and a multiplexed session over an old connection are refused.
- **`keel ssh rollback`** (root) stops the timer, removes only
  `10-keelhost.conf` and the marker, runs `sshd -t` and reloads. This is
  also what the timer runs.
- **After a restart.** The timer lives in memory. `keelhost-ssh-guard.service`
  runs `keel ssh rollback` at boot when the marker exists, so restarting
  the server from the provider's console before confirming brings the old
  settings back.

The drop-in sets: `PubkeyAuthentication yes`, `PasswordAuthentication no`,
`KbdInteractiveAuthentication no`, `PermitEmptyPasswords no`,
`AuthenticationMethods publickey`, `PermitRootLogin no` (or
`prohibit-password`), `MaxAuthTries 3`, `LoginGraceTime 30`,
`MaxStartups 10:30:60`, `X11Forwarding no`, `AllowAgentForwarding no`,
`AllowTcpForwarding local` (the panel tunnel is `ssh -L`), `GatewayPorts
no`, `PermitTunnel no`, `ClientAliveInterval 300`, `ClientAliveCountMax 2`.

**Rate limit.** `keelhost-firewall.sh` adds one rule to its `KEELHOST-IN`
chain: new TCP connections to the ports in `sshd -T` (22 when sshd cannot
say), not from `lo`, are dropped once a source has opened more than 10 in a
minute (burst 10). IPv6 sources are grouped by /64. This is iptables
`hashlimit`, like the rest of that script, not nftables as the blueprint
says: Docker's own rules are iptables, and one tool keeps the script short.
The rate and burst can be set with `KEELHOST_SSH_RATE` and
`KEELHOST_SSH_BURST` in the unit's environment.

**Installer.** `--harden-ssh` runs `keel ssh harden` as the last step and
prints how to confirm; a refusal is a warning and the install still
succeeds. Without it, the closing text suggests `sudo keel ssh harden`. The
installer also turns on `unattended-upgrades` for security updates only
(`52keelhost-unattended-upgrades` clears the distribution's origin lists
and allows only the `-security` pockets) with no automatic reboot.

## Decision

_Not decided yet._

## Consequences

- Owners who log in with a password must add a key first; the command says
  how and changes nothing until then.
- Password logins stay off after `keel` is uninstalled: the uninstaller
  leaves `10-keelhost.conf` in place and says how to remove it, so
  removing the panel never reopens password logins without the owner's
  word.
- A forgotten confirmation costs nothing but a repeat: after N minutes, or
  at the next boot, the old settings are back.
- Agent forwarding and remote port forwarding are off; owners who need
  them can add their own drop-in with a lower number, which `keel ssh
  harden` will then report as a conflict.
- The rate limit can slow an owner who opens many connections at once (for
  example a deployment tool with ten parallel SSH sessions). The limit
  applies per source address, and connections from the server itself are
  not limited.
- Untested so far on a host with systemd as PID 1: the transient timer, the
  boot guard and `ssh.socket` activation. Tested with the real OpenSSH 9.6
  sshd and stand-ins for `systemctl` and `systemd-run`
  (`docs/runbooks/ssh.md`).
