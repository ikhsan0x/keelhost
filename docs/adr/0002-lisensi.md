# ADR-0002: Lisensi

- Status: proposed
- Tanggal: 2026-12-17
- Pengambil keputusan: Kevin

## Konteks

Lisensi menentukan siapa yang bisa memakai dan menjual ulang Keelhost, dan
berkait langsung dengan model monetisasi (ADR-0003). Sampai diputuskan,
`Cargo.toml` memakai `license = "UNLICENSED"` dan repo belum boleh publik.

## Opsi

| | AGPL-3.0 | Apache-2.0 |
| --- | --- | --- |
| Pihak ketiga menjual sebagai SaaS | Wajib membuka perubahan mereka | Bebas, tanpa kewajiban |
| Adopsi oleh perusahaan | Sebagian perusahaan melarang AGPL | Paling mudah |
| Cocok dengan open-core | Ya, biasanya dengan CLA agar fitur berbayar bisa berlisensi lain | Ya, fitur berbayar di repo/lisensi terpisah |
| Contoh di ruang ini | — | Coolify |

## Rekomendasi

Blueprint tidak memilih. Catatan untuk keputusan:

- Jika monetisasi = hosted controller berbayar (ADR-0003 opsi B), AGPL lebih
  melindungi dari pesaing yang menjalankan controller yang sama sebagai SaaS.
- Jika tujuan utama adopsi cepat oleh freelancer dan agensi, Apache-2.0 lebih
  ringan.
- Apa pun pilihannya, putuskan sebelum kontributor eksternal pertama; ganti
  lisensi setelahnya butuh persetujuan semua kontributor (atau CLA).

## Keputusan

(Diisi saat status menjadi `accepted`.)

## Konsekuensi

- Setelah diputuskan: isi `license` di `[workspace.package]`, tambah file
  `LICENSE`, dan sesuaikan allowlist lisensi dependensi di `deny.toml` bila
  perlu.
