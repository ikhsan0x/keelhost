# ADR-0022: A host firewall that cannot lock the owner out

- Status: proposed
- Date: 2026-12-26
- Decision maker: Kevin

## Context

Keelhost's firewall rules cover containers (ADR-0006) and the rate of new
SSH connections (ADR-0013). Any other program that listens on the server is
open to the internet: a MySQL the owner installed by hand, a monitoring
agent, a forgotten test server. ufw closes those ports on some images, but
most VPS images ship with it off, and the panel can neither show nor change
it.

The panel is reached only through an SSH tunnel. A firewall that cuts SSH
therefore cuts off the panel as well, and the owner is left with the
provider's console. The panel may also be compromised one day (see the
threat model), and closing SSH to the owner is a good way to keep them out.

## Options

1. **Drive ufw.** The owner may know it. But its rule files are shared with
   whatever the owner does by hand, it changes one rule at a time, it has no
   way to try rules and go back, and Debian 12 does not install it.
2. **More iptables rules in `keelhost-firewall.sh`.** That script runs with
   Docker, after the network is up, and cannot replace a list of rules in
   one step.
3. **Keelhost's own nftables table, managed by the helper.** One table that
   nothing else writes to, replaced in one transaction.
4. **Leave it to the provider's firewall.** Works, but most owners do not
   set it up, and the panel cannot see it.

## Recommendation

Option 3: the table `inet keelhost`, with one chain on the input hook that
drops by default.

**What always passes:** loopback, answers to connections the server
started, the ICMP and address-lease traffic IPv4 and IPv6 need, SSH, 80/tcp,
443/tcp and 443/udp. The owner adds ports (up to 32 rules, each for everyone
or for up to 8 named addresses) and blocked addresses (up to 200). Blocked
addresses cannot open the web ports or the owner's ports.

**SSH is not a setting.** No request can name it, close it or limit it.
The helper asks `sshd -T` and `ssh.socket` for the ports, keeps the ones it
saved earlier for as long as something still uses them, and puts them before
the blocked addresses. If it cannot find a port it refuses to turn on. When
sshd moves to another port, the helper notices within 30 seconds.

**New rules are on trial.** The helper loads them and goes back to the saved
ones after 120 seconds unless `firewall.confirm` arrives. The rules look at
packets from client to server even on open connections (only the *reply*
direction passes by connection state), so a rule set that would keep the
owner out stalls their tunnel at once: the confirmation cannot arrive, and
the change undoes itself. The opposite holds too: a confirmation that
arrives proves the tunnel still works. The panel confirms small changes by
itself for that reason, and asks the owner only when the firewall is turned
on, because then other programs lose their ports.

**Only confirmed rules are on disk**, in `/var/lib/keelhost-firewall`
(root, 0700). A crash or a restart during a trial brings back the old rules.
They are not in the panel's database: the panel must not be able to change
them without the helper's checks, and they must load before the panel runs.
`keelhost-hostfw.service` loads them before the network is up.

**What the helper refuses**, even from the panel: the Docker API (2375,
2376), Caddy's admin port (2019), the panel's own port (8470) and the app
ports (20000 to 29999, which Caddy serves); database and similar ports (MySQL, Redis, SMB and others) open
to everyone; networks wider than /8 (IPv4) or /16 (IPv6).

**On the server,** `keel firewall status|on|off` works without the panel.
`off` needs neither sshd nor a readable rules file, since it is the way back
in from the provider's console. `on` works only while someone is logged in
over SSH through a port that stays open.

**Installer.** A first install turns the firewall on, unless ufw is on or
`--no-firewall` is given. An update never changes it: a server that already
runs other programs keeps them reachable until the owner decides. `keel
update rollback` to a version without the firewall takes the rules out of the
kernel, since that version could neither change nor remove them.

A change needs a fresh second factor (ADR-0009, ADR-0021); undoing
and confirming do not. Every change is in the audit log.

## Decision

_Not decided yet._

## Consequences

- With the firewall and ufw both on, a packet must pass both. The page says
  so when it sees ufw.
- `nft flush ruleset`, which `nftables.service` runs when it starts, removes
  the table. The helper loads it again within 30 seconds.
- Containers are not covered here. Ports that Docker publishes never reach
  the input hook; `keelhost-firewall.sh` closes them, and opening the port
  on this page does not open them.
- Blocking an address does not keep it from SSH, by design. Key-only logins
  (`keel ssh harden`) are the answer there.
- The panel's port (8470) is on loopback only, so nothing changes for it.
- A stolen browser session cannot change the rules without a fresh code. A
  compromised panel process can: it may turn the firewall off or open
  ports, within what the helper allows. It cannot close or block SSH.
- A second table and a second tool (nft beside iptables) are on the server.
  The existing iptables rules stay as they are and apply after this table.
