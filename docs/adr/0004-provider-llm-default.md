# ADR-0004: Provider LLM default

- Status: proposed
- Tanggal: 2026-12-17
- Pengambil keputusan: Kevin

## Konteks

AI masuk Fase 4. Runbook deterministik berjalan tanpa LLM; LLM hanya dipanggil
saat runbook tidak menyimpulkan atau saat pengguna bertanya. AI hanya
menghasilkan `Plan` bertipe; eksekusi lewat job engine setelah approval.

## Opsi

1. Satu adapter **OpenAI-compatible** (base URL + model + API key), yang juga
   menjangkau banyak provider dan server lokal.
2. Adapter native per provider sejak awal.

## Rekomendasi

Opsi 1 untuk MVP (rekomendasi blueprint). Model default dipilih dari hasil
eval runbook (kumpulan insiden: 502 dari Caddy, restart loop, disk > 85%,
sertifikat gagal, OOM) dan dicatat di sini saat diputuskan.

Batas yang berlaku apa pun providernya: base URL kustom divalidasi anti-SSRF,
log disanitasi (maks. 200 baris, pemindai secret), 20 tool call / 120 detik
per run, budget token harian, dan `keel ai off`.

## Keputusan

(Diisi saat status menjadi `accepted`, termasuk model default yang diuji.)

## Konsekuensi

- `kh-ai` butuh klien HTTP keluar; itu diperbolehkan (lint-arch hanya
  membatasi framework HTTP *server* ke `kh-api`), tetapi `kh-ai` tetap tidak
  boleh bergantung pada `kh-deploy` atau `kh-protocol`.
