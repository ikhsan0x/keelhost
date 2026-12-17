# ADR-0001: Two-process model — non-root panel + root helper

- Status: proposed
- Date: 2026-12-17
- Decision maker: Kevin

## Context

Blueprint v1 used three separate binaries on one node (control plane, local
agent, helper). That adds IPC, packaging and bug surface, while the main
target is a 1 GB VPS with a single node.

## Options

1. **Three processes** (v1): `keelhost` + local `keelhost-agent` + `keelhost-helper`.
2. **Two processes** (v2): `keelhost` (control plane + local agent, non-root) and
   `keelhost-helper` (root, minimal). `keelhost-agent` runs only on remote
   nodes (P2).
3. **One root process**: the simplest, but the whole panel (HTTP, auth,
   AI) runs as root.

## Recommendation

Option 2 (the blueprint v2 recommendation).

- `keelhost` runs as the `keelhost` user, with no capabilities, under a strict
  systemd sandbox. It never opens the Docker socket or the Caddy admin API.
- `keelhost-helper` runs as root, accepts only typed operations from an
  allowlist (max. ~25 in the MVP) over `/run/keelhost/helper.sock`, checks
  the peer with `SO_PEERCRED`, and enforces its own invariants without
  trusting the panel.
- This boundary is enforced by `cargo xtask lint-arch`: the helper may only
  depend on `kh-protocol`.

## Decision

(Filled in when the status becomes `accepted`.)

## Consequences

- (+) A compromised panel does not automatically yield root; it can only
  request operations that pass the helper's invariants.
- (+) A single IPC path to audit and fuzz.
- (−) Every new capability needs a new helper operation + invariant + tests.
- (−) Multi-node (P2) adds `keelhost-agent` with mTLS; the same helper is
  used on remote nodes.
- Destructive operations (deleting an app/volume, restore, firewall changes)
  will later have to carry a passkey assertion over the operation hash, which
  the helper verifies itself.
