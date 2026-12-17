# ADR-0008: Frontend stack versions

- Status: proposed
- Date: 2026-12-17
- Decision maker: Kevin

## Context

Blueprint v2 says "Svelte 5 + SvelteKit 2, adapter-static" and asks for a
check of the latest versions in phase 0. npm check on 17 December 2026:

| Package | Latest | Notes |
| --- | --- | --- |
| `svelte` | 5.61.1 | |
| `@sveltejs/kit` | 3.5.3 | 3.0.0 released 1 October 2026; the 2.x line still exists (2.70.4) |
| `@sveltejs/adapter-static` | 4.0.1 | requires Kit 3 |
| `vite` | 8.4.4 | |
| `typescript` | 7.0.2 | Kit 3 requires `^6.0.0 \|\| ^7.1.0`, so 6.0.3 is used |

## Proposal

Use **SvelteKit 3.5.3** (not 2), because it is the latest stable release and
a new project should not need a migration later. Noticeable differences:

- Configuration lives in `sveltekit({...})` in `vite.config.ts`;
  `svelte.config.js` is no longer read.
- `$lib` is replaced by `#lib` through the `imports` field in `package.json`,
  with file extensions in imports.
- `tsconfig.json` extends `$app/tsconfig`.

Going back to Kit 2 is still possible (tag `version-2`), but means
`svelte.config.js`, `$lib`, and adapter-static 3.x.

## Decision

(Filled in when the status becomes `accepted`.)

## Consequences

- TypeScript is pinned to 6.x until TS 7.1 is stable.
