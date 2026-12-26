# ADR-0004: Default LLM provider

- Status: proposed
- Date: 2026-12-17
- Decision maker: Kevin

## Context

AI comes in Phase 4. Deterministic runbooks run without an LLM; the LLM is
only called when a runbook reaches no conclusion or when the user asks a
question. AI only produces typed `Plan` values; execution goes through the job
engine after approval.

## Options

1. A single **OpenAI-compatible** adapter (base URL + model + API key), which
   also reaches many providers and local servers.
2. Native adapters per provider from the start.

## Recommendation

Option 1 for the MVP (the blueprint recommendation). The default model is
chosen from runbook eval results (an incident set: 502 from Caddy, restart
loop, disk > 85%, failed certificate, OOM) and recorded here once decided.

Option 1 is built (ADR-0025), without a default model: the owner enters one.

Limits that apply whatever the provider: custom base URLs are validated
against SSRF, logs are sanitized (max. 200 lines, secret scanner), 20 tool
calls / 120 seconds per run, a daily token budget, and `keel ai off`.

## Decision

(Filled in when the status becomes `accepted`, including the default model
that was tested.)

## Consequences

- `kh-ai` needs an outbound HTTP client; that is allowed (lint-arch only
  restricts HTTP *server* frameworks to `kh-api`), but `kh-ai` still must not
  depend on `kh-deploy` or `kh-protocol`.
