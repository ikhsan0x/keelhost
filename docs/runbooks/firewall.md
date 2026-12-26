# Runbook: the host firewall

The firewall decides which ports of the server the internet can reach. The
design is in [ADR-0022](../adr/0022-host-firewall.md). You change it in the
panel under **Firewall**; `keel firewall` is for when you cannot reach the
panel.

Always open while it is on: SSH (whatever port sshd uses), 80/tcp, 443/tcp
and 443/udp. Everything else is closed unless you open it.

## Turn it on

A first install does this for you, unless ufw was on or you used
`--no-firewall`. After an update of an older Keelhost it is off.

1. Open **Firewall** in the panel. The list at the bottom shows which ports
   are in use now. Ports you still need: **Keep open**.
2. Press **Turn on** and confirm with a passkey or a code from your
   authenticator app.
3. Check what else connects to this server (monitoring, a VPN, a database
   client). Then press **Keep the new rules**.

Without an answer in two minutes the firewall turns off again.

## Open and close ports

Apps do not need this: Caddy serves them on 80 and 443. Open a port for a
program you run on the server yourself, for one port or a range, over TCP or
UDP, for everyone or for up to 8 addresses.

- Database and similar ports (MySQL, PostgreSQL, Redis, MongoDB, SMB and
  others) need named addresses.
- The Docker API, Caddy's admin port, the panel and the app ports
  (20000-29999) cannot be opened.
- Closing a port ends the connections through it at once.
- A port that a Docker container of your own publishes stays closed, also
  when you open it here: Docker sends it past this firewall, and
  `keelhost-firewall.service` closes that way in
  ([docker-vs-ufw-port-scan.md](docker-vs-ufw-port-scan.md)).

## Block addresses

A blocked address or network (`203.0.113.7`, `198.51.100.0/24`,
`2001:db8::/32`) cannot reach your apps or the ports you opened. It can
still try SSH: the panel can never close SSH, so that no mistake locks you
out. To let only some addresses open one app, see
[web-protection.md](web-protection.md). Failed logins are blocked by themselves (see below), and
[`keel ssh harden`](ssh.md) turns passwords off altogether.

If your domains go through Cloudflare's proxy (orange cloud), the server
sees Cloudflare's addresses and not the visitor's. Block visitors in
Cloudflare then. Records that Keelhost creates are not proxied.

## Failed SSH logins

Ten failed logins within ten minutes block an address from SSH for an hour,
and for a day the next time in the same week. This is on by default and also
works while the firewall is off. Addresses you logged in from during the
last 30 days are never blocked, open sessions are not cut, and your apps stay
reachable for everyone. The design is in
[ADR-0028](../adr/0028-ssh-login-guard.md).

- See and lift blocks in the panel under **Firewall**, or on the server with
  `sudo keel firewall status` and `sudo keel firewall unblock 203.0.113.7`.
- Blocked yourself, for example on a new connection? Wait an hour, use
  another connection (your phone's), or run the `unblock` command on your
  provider's console.
- **Cannot read the SSH log** in the panel: check that
  `sudo journalctl _COMM=sshd -n 5` shows logins.
- The list is empty after a restart of the server. Whoever goes on guessing
  is back on it within minutes.

## With ufw

Both apply: a port must be open in Keelhost and in ufw. The panel says so
when ufw is on. To use only one of them, either leave Keelhost's off or run
`sudo ufw disable`.

## You cannot reach the server

1. Wait two minutes. A change that cut you off undoes itself, and so does a
   restart from your provider's panel during that time.
2. On your provider's console: `sudo keel firewall off`. Your rules are
   kept for later.
3. If `keel` does not work: `sudo nft delete table inet keelhost`. The
   helper loads the rules again within 30 seconds, so also run
   `sudo systemctl stop keelhost-helper` until you know the reason.
4. Still no SSH? The firewall is not the reason. See
   [Getting back in](ssh.md#getting-back-in).

## Look at it on the server

```sh
sudo keel firewall status
sudo nft list table inet keelhost
sudo nft list table inet keelhost_ssh
journalctl -u keelhost-helper -u keelhost-hostfw | grep -i firewall
```

- `on, but its rules are not loaded`: something removed the table, usually
  `nft flush ruleset` (`systemctl restart nftables` runs it). The helper
  loads it again within 30 seconds.
- The confirmed rules are in `/var/lib/keelhost-firewall/rules.json`. Do not
  edit them by hand; a file the helper cannot read stops every change until
  you run `sudo keel firewall off`.
- Changes are in the audit log as `firewall.apply`, `firewall.confirm` and
  `firewall.revert`.

## Tests

`tests/security/helper_firewall.rs` and `helper_ssh_guard.rs` run the real
helper against stand-ins for `nft`, `sshd`, `systemctl` and `journalctl`. `tests/integration/firewall_network.rs`
sends real packets through the kernel's nftables. It changes the firewall of
the network namespace it runs in and refuses to run anywhere but an empty
one:

```sh
CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUNNER="sudo -E unshare --net" \
  cargo test -p keelhost-tests --test firewall_network -- --ignored
```

