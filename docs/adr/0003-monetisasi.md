# ADR-0003: Monetization model

- Status: proposed
- Date: 2026-12-17
- Decision maker: Kevin

## Context

Monetization affects the architecture: where the free/paid feature boundary
lies, and whether the controller must be able to run as a managed service.

## Options

- **A. Open-core**: free core; team features (multi-user RBAC) and multi-node
  are paid. Needs a license/feature-flag mechanism in the binary, and clear
  crate boundaries for paid code.
- **B. Paid hosted controller, free agent**: users install `keelhost-agent` +
  the helper on their VPS; the controller runs as a service. Needs
  multi-tenancy in the controller and the agent mTLS flow from the start of P2.

## Recommendation

The blueprint does not pick one. Notes:

- The MVP (8 weeks) is single-node and self-hosted; neither option changes
  MVP code, except for keeping `kh-core`/`kh-protocol` free of single-tenant
  assumptions.
- Option B moves `keelhost-agent` (P2) and multi-tenancy earlier in the
  priorities.

## Decision

(Filled in when the status becomes `accepted`.)

## Consequences

- Related to ADR-0002 (license).
