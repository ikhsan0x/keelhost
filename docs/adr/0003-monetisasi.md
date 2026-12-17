# ADR-0003: Model monetisasi

- Status: proposed
- Tanggal: 2026-12-17
- Pengambil keputusan: Kevin

## Konteks

Monetisasi memengaruhi arsitektur: di mana batas fitur gratis/berbayar, dan
apakah controller harus bisa berjalan sebagai layanan terkelola.

## Opsi

- **A. Open-core**: inti gratis; fitur tim (RBAC multi-user) dan multi-node
  berbayar. Butuh mekanisme lisensi/feature flag di biner, dan batas crate
  yang jelas untuk kode berbayar.
- **B. Hosted controller berbayar, agent gratis**: pengguna memasang
  `keelhost-agent` + helper di VPS-nya; controller dijalankan sebagai layanan.
  Butuh multi-tenancy di controller dan alur mTLS agent sejak awal P2.

## Rekomendasi

Blueprint tidak memilih. Catatan:

- MVP (8 minggu) adalah single-node self-hosted; kedua opsi tidak mengubah
  kode MVP, kecuali menjaga `kh-core`/`kh-protocol` tetap bersih dari asumsi
  single-tenant.
- Opsi B menggeser prioritas `keelhost-agent` (P2) dan multi-tenancy lebih
  awal.

## Keputusan

(Diisi saat status menjadi `accepted`.)

## Konsekuensi

- Terkait ADR-0002 (lisensi).
