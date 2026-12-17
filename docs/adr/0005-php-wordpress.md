# ADR-0005: PHP/WordPress

- Status: proposed
- Tanggal: 2026-12-17
- Pengambil keputusan: Kevin

## Konteks

Banyak klien freelancer masih memakai WordPress/PHP. Keelhost container-first.

## Opsi

1. **Template container** (P1): WordPress/PHP sebagai template Docker biasa,
   memakai semua kontrol isolasi P0 yang sudah ada.
2. **PHP-FPM native per user** seperti CloudPanel: lebih ringan per situs,
   tetapi butuh isolasi filesystem per user, kuota dan pengelolaan versi PHP
   sendiri. Perkiraan +4 minggu.

## Rekomendasi

Blueprint menyebut kedua opsi beserta biayanya. Opsi 1 menjaga satu model
isolasi (container) dan tidak menambah operasi helper baru; opsi 2 menambah
permukaan helper (user Linux, pool FPM, kuota).

## Keputusan

(Diisi saat status menjadi `accepted`.)

## Konsekuensi

- Opsi 2 berarti operasi helper baru (`php.create_pool`, `user.create`, …)
  yang masing-masing butuh invarian, tes keamanan dan target fuzz.
