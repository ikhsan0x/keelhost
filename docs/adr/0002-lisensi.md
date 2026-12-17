# ADR-0002: License

- Status: proposed
- Date: 2026-12-17
- Decision maker: Kevin

## Context

The license determines who can use and resell Keelhost, and is tied directly
to the monetization model (ADR-0003). Until it is decided, `Cargo.toml` uses
`license = "UNLICENSED"` and the repo must not go public.

## Options

| | AGPL-3.0 | Apache-2.0 |
| --- | --- | --- |
| Third parties selling it as SaaS | Must publish their changes | Free to, with no obligations |
| Adoption by companies | Some companies ban AGPL | Easiest |
| Fits open-core | Yes, usually with a CLA so paid features can use another license | Yes, paid features in a separate repo/license |
| Examples in this space | — | Coolify |

## Recommendation

The blueprint does not pick one. Notes for the decision:

- If monetization = paid hosted controller (ADR-0003 option B), AGPL better
  protects against competitors running the same controller as SaaS.
- If the main goal is fast adoption by freelancers and agencies, Apache-2.0 is
  lighter.
- Whichever is chosen, decide before the first external contributor; changing
  the license afterwards needs consent from every contributor (or a CLA).

## Decision

(Filled in when the status becomes `accepted`.)

## Consequences

- Once decided: set `license` in `[workspace.package]`, add a `LICENSE`
  file, and adjust the dependency license allowlist in `deny.toml` if
  needed.
