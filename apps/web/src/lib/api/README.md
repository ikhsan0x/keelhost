# Generated API client types

Everything in this folder except this README is generated and must never be
edited by hand:

- `openapi.json` comes from the Rust handlers:
  `UPDATE_OPENAPI=1 cargo test -p kh-api --test api` (a test fails while it
  is stale). `keelhost openapi` prints the same document.
- `schema.d.ts` comes from `openapi.json`: `bun run gen:api` (CI fails if it
  differs).

UI code calls the panel through the typed client in `src/lib/panel.svelte.ts`.
`cargo xtask lint-arch` fails on a raw `fetch(` anywhere else in `src/`.
