# Rules for AI coding agents in this repo

Keelhost is a lightweight, security-first hosting panel for small Linux VPSes.
The architecture is documented in `docs/adr/` and the blueprint; read the
relevant ADR before changing a crate's responsibilities.

## Before you change code

- Use the code-review-graph MCP tools before opening many files:
  `get_architecture_overview_tool` to orient, `semantic_search_nodes_tool` /
  `query_graph_tool` to find existing code before writing new code.
- Run `get_impact_radius_tool` before changing `kh-core`, `kh-protocol`,
  a database schema in `migrations/`, or the `Plan` type.
- The graph is a navigation aid, not a source of truth. In `keelhost-helper`,
  auth and secret handling, always read the code itself.

## Dependency rules (enforced by `cargo xtask lint-arch`)

1. `kh-core` and `kh-protocol` are pure: no Tokio, no I/O, no network crates.
2. `keelhost-helper` depends only on `kh-protocol` among workspace crates, and
   never on `kh-api`, `kh-ai`, `kh-store`, `kh-core` or any HTTP crate.
3. `kh-ai` and `kh-mcp` never depend on `kh-deploy` or `kh-protocol`. AI
   produces `Plan` values and API requests; it can never call the helper.
4. Only `kh-api` depends on an HTTP server framework. The web UI calls the
   generated client in `apps/web/src/lib/api/` and never uses `fetch(` elsewhere.

## Hard rules

- Never change `bins/keelhost-helper/` or `crates/kh-protocol/` without adding
  or updating a test in `tests/security/`.
- Every new helper operation needs: a `kh_protocol::Operation` variant with
  validated argument types, an invariant check in
  `bins/keelhost-helper/src/invariants.rs`, a regression test, and a fuzz
  target update.
- `unsafe` is forbidden workspace-wide. `unwrap`/`expect` are denied outside
  tests. Use `thiserror` in library crates; `anyhow` only in `bins/` and `xtask`.
- No tool may accept a shell command or a free-form path. No secret value may
  reach logs, the UI or an LLM payload.
- Never edit files in `apps/web/src/lib/api/` by hand except `README.md`.
- Comments and identifiers are in English.
- Do not add a `Co-Authored-By` trailer or a "Generated with" line to
  commit messages or pull request descriptions.

## Commands

```bash
cargo build --workspace
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all -- --check
cargo xtask lint-arch
cargo deny check
bun install && bun run build && bun run check   # web UI
```

## Conventions

- Conventional Commits (`feat(helper): ...`, `fix(protocol): ...`).
- One ADR per architecture decision in `docs/adr/`.
- Unit tests in the same file; cross-crate tests in `tests/integration/`;
  every security bug gets a regression test in `tests/security/`.
- Functions over 60 lines or files over 400 lines get flagged for review.
