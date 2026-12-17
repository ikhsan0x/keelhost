# Keelhost

Panel hosting self-hosted yang ringan dan aman untuk VPS kecil (target: panel +
helper < 100 MB RSS di VPS 1 GB), dengan AI ops yang tidak bisa melewati approval.

> Status: **fase 0** (kerangka repo + spike helper). Belum siap dipakai.

## Arsitektur singkat

- `keelhost`: control plane non-root (API, UI, job engine).
- `keelhost-helper`: helper root minimal. Satu-satunya proses yang menyentuh
  Docker, Caddy dan firewall. Menerima operasi bertipe dari allowlist lewat
  Unix socket yang dicek dengan `SO_PEERCRED`.
- `keel`: CLI break-glass (`recover`, `lockdown`, `ai off`).
- `keelhost-agent`: agent node remote (P2).

Lihat `docs/adr/` untuk keputusan arsitektur dan `docs/threat-model/` untuk
model ancaman.

## Pengembangan

```bash
cargo build --workspace
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo xtask lint-arch          # aturan dependensi antar crate
cargo deny check               # lisensi, advisory, sumber
bun install && bun run build   # UI (apps/web)
```

Struktur repo mengikuti blueprint v2: `crates/` (library), `bins/` (biner),
`apps/web` (SvelteKit SPA), `migrations/`, `packaging/`, `tests/`, `fuzz/`,
`docs/`, `xtask/`.

## Lisensi

Belum ditentukan (lihat ADR-0002).
