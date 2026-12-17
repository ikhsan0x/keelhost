# Generated API client

Everything in this folder except this README is generated from the panel's
OpenAPI document (`bun run gen:api`) and must never be edited by hand.
UI code calls the panel only through this client: `cargo xtask lint-arch`
fails on a raw `fetch(` anywhere else in `src/`.
