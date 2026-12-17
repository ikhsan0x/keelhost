# ADR-0001: Model dua proses — panel non-root + helper root

- Status: proposed
- Tanggal: 2026-12-17
- Pengambil keputusan: Kevin

## Konteks

Blueprint v1 memakai tiga biner terpisah di satu node (control plane, agent
lokal, helper). Itu menambah IPC, packaging dan permukaan bug, padahal target
utamanya VPS 1 GB dengan satu node.

## Opsi

1. **Tiga proses** (v1): `keelhost` + `keelhost-agent` lokal + `keelhost-helper`.
2. **Dua proses** (v2): `keelhost` (control plane + agent lokal, non-root) dan
   `keelhost-helper` (root, minimal). `keelhost-agent` hanya dijalankan di
   node remote (P2).
3. **Satu proses root**: paling sederhana, tetapi seluruh panel (HTTP, auth,
   AI) berjalan sebagai root.

## Rekomendasi

Opsi 2 (rekomendasi blueprint v2).

- `keelhost` berjalan sebagai user `keelhost`, tanpa capability, dengan
  sandbox systemd ketat. Ia tidak pernah membuka Docker socket atau Caddy
  admin API.
- `keelhost-helper` berjalan sebagai root, hanya menerima operasi bertipe
  dari allowlist (maks. ~25 di MVP) lewat `/run/keelhost/helper.sock`,
  mengecek peer dengan `SO_PEERCRED`, dan menegakkan invariannya sendiri
  tanpa memercayai panel.
- Batas ini ditegakkan oleh `cargo xtask lint-arch`: helper hanya boleh
  bergantung pada `kh-protocol`.

## Keputusan

(Diisi saat status menjadi `accepted`.)

## Konsekuensi

- (+) Panel yang dibobol tidak otomatis memberi root; ia hanya bisa meminta
  operasi yang lolos invarian helper.
- (+) Satu jalur IPC untuk diaudit dan di-fuzz.
- (−) Setiap kemampuan baru butuh operasi helper baru + invarian + tes.
- (−) Multi-node (P2) menambah `keelhost-agent` dengan mTLS; helper yang sama
  dipakai di node remote.
- Operasi destruktif (hapus app/volume, restore, ubah firewall) nantinya wajib
  membawa assertion passkey atas hash operasi yang diverifikasi helper sendiri.
