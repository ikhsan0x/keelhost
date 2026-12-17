# Runbook: spike helper ↔ Caddy asli

Tes otomatis (`cargo test -p keelhost-tests`) memakai Caddy tiruan di proses
yang sama. Runbook ini menjalankan alur yang sama melawan Caddy sungguhan.
Dijalankan sekali pada 2026-12-17; hasilnya di bagian akhir.

## Langkah (Linux, sebagai root, mesin uji)

1. Pasang Caddy v2.11.9 (paket resmi atau `packaging/caddy/build-caddy.sh`).
2. `mkdir -p /run/keelhost && caddy run --config packaging/caddy/bootstrap.json`
   - Cek mode socket: `stat -c '%a %U' /run/keelhost/caddy-admin.sock`
     → harus `600`. Jika sufiks `|0600` tidak didukung versi ini, catat dan
     pakai `chmod` dari helper sebagai gantinya.
3. Build dan jalankan helper:
   `cargo build -p keelhost-helper && sudo target/debug/keelhost-helper --socket /run/keelhost/helper.sock --allow-uid $(id -u <user-uji>) --caddy-admin /run/keelhost/caddy-admin.sock`
4. Sebagai `<user-uji>`, kirim request `caddy.apply_route` (lihat format di
   `crates/kh-protocol/src/message.rs`, tes `wire_format_is_stable`). Contoh
   dengan Python:
   ```python
   import json, socket, struct
   req = {"version":1,"id":1,"op":{"name":"caddy.apply_route","args":{
     "app":"demo","hosts":["demo.example.com"],"upstream":{"kind":"loopback","port":3000}}}}
   body = json.dumps(req).encode()
   s = socket.socket(socket.AF_UNIX); s.connect("/run/keelhost/helper.sock")
   s.sendall(struct.pack(">I", len(body)) + body)
   n = struct.unpack(">I", s.recv(4))[0]; print(s.recv(n).decode())
   ```
5. Verifikasi: `curl --unix-socket /run/keelhost/caddy-admin.sock -H 'Host: localhost' http://localhost/id/kh-route-demo`
6. Uji negatif: jalankan langkah 4 sebagai user lain → koneksi ditutup tanpa
   jawaban; dari dalam container, `/run/keelhost` tidak terlihat.

## Yang dicatat

Output langkah 4–6, versi Caddy, dan apakah header `Host: localhost` diterima.

## Hasil 2026-12-17 (Caddy v2.11.9, rilis resmi linux_amd64, checksum SHA-512 cocok)

Dijalankan di mesin uji cloud sebagai root, dengan salinan `bootstrap.json` yang
listen di `:18080` dan `automatic_https` dimatikan. `bootstrap.json` asli lolos
`caddy validate`.

- Sufiks `|0600` didukung: socket admin `600 root:root`.
- Socket helper `660 root:<grup>`; user uji yang ada di allowlist bisa `helper.ping`.
- `caddy.apply_route` pertama: `created`; diulang: `replaced`; hanya 1 route di Caddy.
- `GET /id/kh-route-demo` sama persis dengan yang dikirim; header `Host: localhost` diterima.
- Trafik `Host: demo.example.com` ke `:18080` diteruskan ke backend `127.0.0.1:3000`.
- App kedua dengan upstream `app_container` dibuat sebagai route terpisah.
- Negatif:
  - user di luar grup: tidak bisa membuka socket (EACCES);
  - user di grup tapi bukan di allowlist: koneksi ditutup tanpa jawaban, tercatat di log helper;
  - user uji langsung ke socket admin Caddy: gagal terhubung;
  - app lain mencoba memakai host yang sama: `conflict`;
  - upstream ke port 2019: `invariant_violation`.

Temuan untuk diputuskan: host yang tidak cocok dengan route mana pun dijawab
Caddy dengan `200` kosong. Sebaiknya bootstrap punya route penutup yang
menjawab `404` (atau `421`) supaya domain liar tidak terlihat seperti app.
