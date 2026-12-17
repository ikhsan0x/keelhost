# Keelhost

A lightweight, secure, self-hosted hosting panel for small VPSes (target: panel +
helper < 100 MB RSS on a 1 GB VPS), with AI ops that can never bypass approval.

> Status: **phase 0** (repo skeleton + helper spike). Not ready for use.

## Architecture at a glance

- `keelhost`: non-root control plane (API, UI, job engine).
- `keelhost-helper`: minimal root helper. The only process that touches
  Docker, Caddy and the firewall. It accepts typed operations from an allowlist
  over a Unix socket checked with `SO_PEERCRED`.
- `keel`: break-glass CLI (`recover`, `lockdown`, `ai off`).
- `keelhost-agent`: remote node agent (P2).

See `docs/adr/` for architecture decisions and `docs/threat-model/` for the
threat model.

## Development

```bash
cargo build --workspace
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo xtask lint-arch          # dependency rules between crates
cargo deny check               # licenses, advisories, sources
bun install && bun run build   # UI (apps/web)
```

The repo layout follows blueprint v2: `crates/` (libraries), `bins/` (binaries),
`apps/web` (SvelteKit SPA), `migrations/`, `packaging/`, `tests/`, `fuzz/`,
`docs/`, `xtask/`.

## License

Not decided yet (see ADR-0002).
