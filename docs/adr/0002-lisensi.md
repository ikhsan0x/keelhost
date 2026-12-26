# ADR-0002: License

- Status: accepted
- Date: 2026-12-17, accepted 2026-12-26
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

**GPL-3.0**, chosen by Kevin on 2026-12-26. It was not in the table above: it
is the license whose text the repository has carried in `LICENSE` since the
first commit.

- Anyone may use, change and sell Keelhost.
- Whoever gives a changed version to others must give them its source under
  the same license.
- Unlike with AGPL-3.0, whoever only runs a changed version as a service does
  not have to publish the changes.

The SPDX identifier is `GPL-3.0-only`, the narrow reading. As long as Kevin
holds all the copyright, it can still be widened to `GPL-3.0-or-later`.

## Consequences

- `license` in `[workspace.package]` is `GPL-3.0-only`, and the README says so.
- Dependencies stay limited to the permissive licenses in `deny.toml`, which
  may all be combined with GPL-3.0. Caddy (Apache-2.0) is a separate program
  in the same archive.
- Every published release needs its source to stay available: the tag in this
  repository, and the versions that `build-caddy.sh` and the lock files pin.
- A paid part under another license (ADR-0003) cannot simply be linked into
  these programs once others hold copyright in them. Decide on a contributor
  agreement before accepting the first outside contribution if that matters.
