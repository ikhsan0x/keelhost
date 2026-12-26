# ADR-0028: Blocking addresses that guess SSH passwords

- Status: proposed
- Date: 2026-12-26
- Decision maker: Kevin

## Context

Every server on the internet gets a constant stream of SSH login attempts.
Keelhost slows them down (10 new connections a minute per address,
ADR-0013) but never stops them: at that rate one address can still try
thousands of passwords a day. Key-only logins solve this for good, but the
owner has to set them up. OpenSSH 9.8 has `PerSourcePenalties` for this;
Ubuntu 24.04 ships 9.6 and Debian 12 ships 9.2.

SSH is also the only way to the panel, so blocking the owner by mistake is
worse than any attack this stops.

## Options

1. **fail2ban.** Well known. But a Python service of 30 to 50 MB on a server
   that may have 1 GB, a second set of firewall rules, and its default
   settings can block the owner.
2. **sshguard or CrowdSec.** The same points; CrowdSec also sends data about
   attacks to its maker.
3. **The helper reads sshd's messages itself** and keeps the blocked
   addresses in an nftables set. It already runs, already manages nftables,
   and knows the SSH ports.
4. **Only the rate limit.** Not enough, see above.

## Recommendation

Option 3, on by default.

**What counts.** The helper follows the journal with `journalctl`, filtered
by fields that journald sets itself (`_UID=0`, `_COMM=sshd` or
`sshd-session`), so no other program can write messages it believes. A
refused password counts as one failure. A connection that ends without a
login counts once, because sshd does not log refused keys by default. The
client chooses the user name and sshd repeats it in its messages, so the
address is read from the end of the line, where sshd puts it: a user called
`x from 192.0.2.1 port 22` blames nobody else.

**When.** 10 failures within 10 minutes block an address for an hour, and
for a day if that happens again within a week. IPv6 counts and blocks by
/64.

**Never the owner.** An address with a successful login in the last 30 days
is not counted at all; the helper learns those from the journal when it
starts. A login that succeeds lifts the block on its address. Only *new* SSH
connections are dropped, so open sessions and the tunnel to the panel go on,
and nothing else on the server is closed to the address. Every block ends by
itself.

**Where.** A table of its own, `inet keelhost_ssh`, apart from the host
firewall (ADR-0022): it works while the firewall is off, and replacing the
firewall's rules does not empty it. The kernel ends each block on time. The
list survives a restart of the helper, not a restart of the server.

**The panel** can show the list, lift a block and turn this off, each with a
fresh code and an entry in the audit log. It cannot add an address: no
operation has a field for one, so a compromised panel cannot use this to
keep the owner out. On the server, `keel firewall unblock ADDRESS` lifts a
block and `keel firewall status` shows the list.

## Decision

_Not decided yet._

## Consequences

- An owner who mistypes a password ten times from a new address waits an
  hour, uses another connection, or runs `keel firewall unblock` on the
  provider's console.
- Someone who shares the owner's address (an office, a mobile network) is
  not blocked either.
- Guessing spread over many addresses, each below the limit, is not stopped.
  Key-only logins are the answer to that (`keel ssh harden`).
- A server that does not log sshd to the journal gets no protection from
  this; the panel then says "Cannot read the SSH log".
- Up to 65,535 IPv4 addresses and as many IPv6 networks can be blocked at
  once. The helper counts failures for at most 4,096 sources and forgets the
  oldest first.
- One `journalctl` process runs beside the helper.
