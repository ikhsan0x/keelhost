# ADR-0007: Panel ↔ helper protocol

- Status: proposed
- Date: 2026-12-17
- Decision maker: Kevin

## Context

The phase 0 spike needs a message format between `keelhost` (non-root) and
`keelhost-helper` (root). The blueprint requires a typed protocol, an explicit
version, re-validation of every argument, and fuzzing.

## Proposal (used by the spike)

- **Transport**: Unix stream socket `/run/keelhost/helper.sock`, mode 0660,
  group `keelhost`. The socket is created with umask 0177 and then widened to
  0660, so there is never a window in which the socket is open to all users.
- **Peer authentication**: `SO_PEERCRED` (via `rustix`, without `unsafe`). The
  UID must be in `--allow-uid`. A rejected peer gets no answer at all.
- **Framing**: big-endian `u32` length prefix + JSON body, max. 64 KiB.
  The length is validated before allocation.
- **Version**: the `version` field is read first; any other version is
  answered with `unsupported_version` before the rest of the message is parsed.
- **Types**: `serde` with `deny_unknown_fields`; arguments use validated types
  (`AppName`, `Hostname`, `Upstream`), so bad values fail during
  deserialization. There are no free-form string fields for addresses, paths
  or commands.
- **Helper invariants** (second layer, in `bins/keelhost-helper/src/invariants.rs`):
  reserved app names, a limit on the number of hosts, no duplicates, wildcards
  only when the DNS-01 build is enabled, loopback ports ≥ 1024 and not
  2019/8470, route id derived by the helper itself (`kh-route-<app>`), dial
  target derived by the helper (`127.0.0.1:<port>` or `kh-app-<app>:<port>`).
- **Caddy admin**: the helper uses a small, home-grown HTTP/1.1 client over a
  Unix socket (the lint-arch rules forbid HTTP crates in the helper). The
  `caddy.apply_route` flow: GET routes → reject if the host is used by another
  route → PATCH `/id/kh-route-<app>` or POST to the routes array → GET it back
  and compare (verify the result).
- **Concurrency**: connections are served one at a time so Caddy/firewall
  changes don't interleave; 5-second I/O timeout, max. 32 requests per
  connection.

## Rejected alternatives

- gRPC / HTTP over a Unix socket: adds large dependencies to the root helper.
- A custom binary format: smaller, but harder to debug and audit.
  JSON + a size limit + fuzzing is enough for the low message volume.

## Decision

(Filled in when the status becomes `accepted`.)

## Consequences

- Every new operation = an `Operation` variant + invariant + tests in
  `tests/security/` + a fuzz target update.
- Hash-bound approval for destructive operations will add a passkey
  assertion field to the request (a protocol version change).
