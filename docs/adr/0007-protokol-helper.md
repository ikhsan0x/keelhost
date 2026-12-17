# ADR-0007: Protokol panel ↔ helper

- Status: proposed
- Tanggal: 2026-12-17
- Pengambil keputusan: Kevin

## Konteks

Spike fase 0 butuh format pesan antara `keelhost` (non-root) dan
`keelhost-helper` (root). Blueprint mensyaratkan protokol bertipe, versi
eksplisit, validasi ulang setiap argumen dan fuzzing.

## Usulan (yang dipakai spike)

- **Transport**: Unix stream socket `/run/keelhost/helper.sock`, mode 0660,
  grup `keelhost`. Socket dibuat dengan umask 0177 lalu dilebarkan ke 0660,
  jadi tidak pernah ada jendela waktu saat socket terbuka untuk semua user.
- **Autentikasi peer**: `SO_PEERCRED` (via `rustix`, tanpa `unsafe`). UID
  harus ada di `--allow-uid`. Peer yang ditolak tidak mendapat jawaban apa pun.
- **Framing**: prefix panjang `u32` big-endian + body JSON, maks. 64 KiB.
  Panjang divalidasi sebelum alokasi.
- **Versi**: field `version` dibaca lebih dulu; versi lain dijawab
  `unsupported_version` sebelum sisa pesan di-parse.
- **Tipe**: `serde` dengan `deny_unknown_fields`; argumen memakai tipe
  tervalidasi (`AppName`, `Hostname`, `Upstream`) sehingga nilai buruk gagal
  saat deserialisasi. Tidak ada field string bebas untuk alamat, path atau
  perintah.
- **Invarian helper** (lapis kedua, di `bins/keelhost-helper/src/invariants.rs`):
  nama app cadangan, batas jumlah host, tanpa duplikat, wildcard hanya bila
  build DNS-01 aktif, port loopback ≥ 1024 dan bukan 2019/8470, route id
  diturunkan helper sendiri (`kh-route-<app>`), target dial diturunkan helper
  (`127.0.0.1:<port>` atau `kh-app-<app>:<port>`).
- **Caddy admin**: helper memakai klien HTTP/1.1 kecil buatan sendiri di atas
  Unix socket (aturan lint-arch melarang crate HTTP di helper). Alur
  `caddy.apply_route`: GET routes → tolak bila host dipakai route lain →
  PATCH `/id/kh-route-<app>` atau POST ke array routes → GET balik dan
  bandingkan (verifikasi hasil).
- **Konkurensi**: koneksi dilayani berurutan agar perubahan Caddy/firewall
  tidak saling menyela; timeout I/O 5 detik, maks. 32 request per koneksi.

## Alternatif yang ditolak

- gRPC / HTTP di atas Unix socket: menambah dependensi besar ke helper root.
- Format biner kustom: lebih kecil, tetapi lebih sulit di-debug dan diaudit.
  JSON + batas ukuran + fuzzing cukup untuk volume pesan yang rendah.

## Keputusan

(Diisi saat status menjadi `accepted`.)

## Konsekuensi

- Setiap operasi baru = varian `Operation` + invarian + tes di
  `tests/security/` + pembaruan target fuzz.
- Approval terikat hash untuk operasi destruktif akan menambah field assertion
  passkey pada request (perubahan versi protokol).
