# ADR-0014: A static demo of the web UI on GitHub Pages

- Status: proposed
- Date: 2026-12-21
- Decision maker: Kevin

## Context

Trying the panel takes a VPS and an install. A public demo should show every
page without a server, must not become a second UI to maintain, and must not
weaken the real panel.

## Options

1. A separate demo app or static screenshots. Drifts from the panel.
2. A hosted panel with a shared account. Needs a server, and gives strangers a
   real root helper to poke at.
3. The same UI built in a `demo` mode, with the API answered in the browser.

## Recommendation

Option 3. `bun run build:demo` (Vite mode `demo`) builds the same pages. The
typed client in `src/lib/panel.svelte.ts` is the only place that switches:
in demo mode it loads `src/lib/demo/handlers.ts`, which answers from memory.

- The mode is a build-time constant, so the panel's own build contains no demo
  code. `bun run check:demo` fails in CI if it does, and also if an operation
  in `openapi.json` has no demo handler.
- The demo sends no request to any API and stores nothing; a reload starts over.
  Secrets typed into it are dropped, never kept.
- It is built with the base path `/keelhost`, so links in the UI go through
  `resolve()` from `$app/paths` instead of a bare `/…`.

## Decision

(Filled in when the status becomes `accepted`.)

## Consequences

- A new API operation needs a handler in `src/lib/demo/handlers.ts`.
- GitHub Pages serves unknown paths from `404.html`: a deep link renders
  normally, but with HTTP status 404.
- GitHub Pages cannot send the panel's CSP header; only the `<meta>` policy
  applies to the demo.
