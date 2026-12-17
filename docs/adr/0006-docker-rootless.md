# ADR-0006: Rootful vs rootless Docker

- Status: proposed
- Date: 2026-12-17
- Decision maker: Kevin

## Context

Rootless Docker is more secure, but ports < 1024, cgroup limits and I/O
performance are more complicated. In addition, ports published by Docker
bypass UFW because NAT happens before the UFW rules (Docker documentation,
"Packet filtering and firewalls").

## Options

1. **Rootful + v2 rules** for the MVP.
2. **Rootless** as the default.

## Recommendation

Option 1 for the MVP, with rootless as an experimental option (the blueprint
recommendation). The v2 rules that must come with rootful:

- Containers only publish to `127.0.0.1`; public traffic always goes through
  Caddy. The helper rejects `0.0.0.0:*` unless approved.
- The helper writes rules in the `DOCKER-USER` chain (nftables), including
  drops to `169.254.169.254` / `fd00:ec2::254` and to the host IP.
- `userns-remap`, `icc=false`, `cap_drop: ALL`, `no-new-privileges`, read-only
  rootfs, CPU/RAM/pids/log limits.
- An external port scan as an E2E test on every release
  (`tests/security/docker-ufw-portscan.sh`, runbook
  `docs/runbooks/docker-vs-ufw-port-scan.md`).

## Decision

(Filled in when the status becomes `accepted`, after the port scan results on
a 1 GB VPS.)

## Consequences

- The port scan spike results (not run yet) become the evidence for this
  decision.
