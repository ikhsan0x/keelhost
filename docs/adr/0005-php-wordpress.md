# ADR-0005: PHP/WordPress

- Status: proposed
- Date: 2026-12-17
- Decision maker: Kevin

## Context

Many freelancer clients still use WordPress/PHP. Keelhost is container-first.

## Options

1. **Container template** (P1): WordPress/PHP as a regular Docker template,
   using all the P0 isolation controls that already exist.
2. **Native per-user PHP-FPM**, like CloudPanel: lighter per site, but needs
   per-user filesystem isolation, quotas and its own PHP version management.
   Estimated +4 weeks.

## Recommendation

The blueprint lists both options with their costs. Option 1 keeps a single
isolation model (containers) and adds no new helper operations; option 2 adds
helper surface (Linux users, FPM pools, quotas).

ADR-0026 works option 1 out for WordPress.

## Decision

(Filled in when the status becomes `accepted`.)

## Consequences

- Option 2 means new helper operations (`php.create_pool`, `user.create`, …),
  each needing invariants, security tests and a fuzz target.
