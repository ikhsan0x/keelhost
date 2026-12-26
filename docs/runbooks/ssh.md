# Runbook: key-only SSH

Status: `keel ssh` was tested against the real OpenSSH 9.6 sshd in a
container without systemd, with small stand-ins for `systemctl` and
`systemd-run` (results at the end). The transient timer, the boot guard and
Ubuntu's `ssh.socket` have not been tried on a real server yet. Read
"Getting back in" before you run `harden` on a server you care about.

Design: [ADR-0013](../adr/0013-ssh-hardening.md).

## Before you start

- You need a provider console (the web terminal of your VPS provider) or
  another way in that does not use SSH. Find it now.
- Log in with a key, not a password. If `ssh -o PasswordAuthentication=no
  you@server` does not work, add your key first:

  ```sh
  # on your computer
  ssh-copy-id you@server
  ```

- With the default `--root-login no`, the account you use must be in the
  `sudo` group (`admin` or `wheel` also count) and have your key. If you log
  in only as root, either create such an account or use
  `--root-login prohibit-password`:

  ```sh
  sudo adduser kevin
  sudo usermod -aG sudo kevin
  sudo install -d -m 700 -o kevin -g kevin ~kevin/.ssh
  sudo install -m 600 -o kevin -g kevin ~/.ssh/authorized_keys ~kevin/.ssh/
  ```

## Harden

1. Look first: `sudo keel ssh status` and `sudo keel ssh harden --dry-run`.
   Both show which accounts can log in with a key and what would change.
2. Apply: `sudo keel ssh harden` (add `--root-login prohibit-password` to
   keep root logins with a key, or `--minutes 20` for more time).
3. Keep that session open. From a NEW terminal on your computer, log in
   again with your key and run `sudo keel ssh confirm`. Use a fresh
   connection: with `ControlMaster` in your SSH config, add
   `-o ControlPath=none`, or `confirm` sees the old connection and refuses.
4. If you do nothing, the old settings come back after the time you chose
   (10 minutes by default), or at the next restart.

`keel ssh rollback` undoes it at any time, confirmed or not.

`harden` changes nothing when:

- no suitable account has a key (it says how to add one);
- another file sets one of the options first, for example a `05-*.conf` in
  `/etc/ssh/sshd_config.d/` or a line above the `Include` in
  `/etc/ssh/sshd_config` (it names the option and its current value);
- `sshd -t` refuses the configuration;
- `systemd-run` cannot arm the timer.

## Rate limit

`keelhost-firewall.service` drops new SSH connections from an address that
has opened more than 10 in the last minute (IPv6: per /64). Connections
from the server itself are not limited. It reads the ports from `sshd -T`
when it starts; after changing `Port`, run
`sudo systemctl restart keelhost-firewall`. The host firewall
([firewall.md](firewall.md)) follows a new port by itself. To see it:
`sudo iptables -S KEELHOST-IN`. To change it, add a drop-in for
`keelhost-firewall.service` with `Environment=KEELHOST_SSH_RATE=20/minute`
and `Environment=KEELHOST_SSH_BURST=20`.

An address that keeps failing to log in is blocked for an hour or a day:
[firewall.md](firewall.md#failed-ssh-logins).

## Security updates

The installer turns on `unattended-upgrades` for the `-security` pockets
only (`/etc/apt/apt.conf.d/52keelhost-unattended-upgrades`), without
automatic reboots. Check with `sudo unattended-upgrade --dry-run --debug`:
the line "Allowed origins are" lists only security pockets. Kernel updates
need a reboot you choose; `ls /var/run/reboot-required` says when.

## Getting back in

If SSH refuses you after `harden`:

1. Wait. Unless you ran `confirm`, the old settings come back after the
   time you chose.
2. Restart the server from the provider's panel. Before `confirm`, the
   boot guard (`keelhost-ssh-guard.service`) puts the old settings back.
3. Use the provider console (it does not go through sshd), log in there
   with the account's password (if it has none, most providers can reset
   it from their panel), and run `sudo keel ssh rollback`, or delete
   `/etc/ssh/sshd_config.d/10-keelhost.conf` and run
   `sudo systemctl reload ssh`.
4. Some providers have a rescue mode: boot it, mount the disk, and delete
   that same file.

After an uninstall the file stays, so password logins stay off; delete it
as in step 3 if you want them back.

## Tested so far (2026-12-18, cloud container, Ubuntu 24.04, OpenSSH 9.6p1)

sshd ran as a normal daemon. `systemctl try-reload-or-restart ssh.service`
was a script that sent SIGHUP to it, and `systemd-run` a script that ran
`keel ssh rollback` after the given seconds.

- Before: password and key logins work. `status` and `harden --dry-run`
  list the accounts and the 11 settings that change.
- `harden --minutes 2` from an SSH session (sudo): password login refused
  ("Permission denied (publickey)"), key login works. `confirm` in the same
  session refused; `confirm` from a new session works; 2 minutes later the
  settings are still in place. `rollback`: password login works again.
- `--root-login prohibit-password`: root logs in with a key, passwords
  refused. Without `confirm`, the timer removed the file after 2 minutes
  and password logins worked again.
- Refused, with nothing left behind: another drop-in setting
  `PasswordAuthentication yes` first; a broken drop-in (`sshd -t` fails);
  `confirm` from a console; `harden` while a change waits; no sudo account
  with a key; a non-root user.
- Rate limit, from a network namespace over a veth pair: 15 quick
  connections, 10 accepted and 5 dropped; one more accepted after 7
  seconds; 15 from 127.0.0.1 all accepted; `Port 22` + `Port 2222` both
  limited. IPv6 was not tried (the container's kernel has no IPv6).
- `unattended-upgrade --dry-run --debug` with the Keelhost file: allowed
  origins were only `noble-security` and the ESM security pockets; a
  third-party repository was not upgraded.

Still to try on a real server: the timer from `systemd-run`, the boot
guard after a restart, Ubuntu 24.04 with `ssh.socket`, Debian 12
(OpenSSH 9.2), IPv6 rate limiting, and `install.sh --harden-ssh` end to
end.
