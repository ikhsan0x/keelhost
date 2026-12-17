# Runbook: spike helper ↔ Caddy asli

Tes otomatis (`cargo test -p keelhost-tests`) memakai Caddy tiruan di proses
yang sama. Runbook ini menjalankan alur yang sama melawan Caddy sungguhan.
Belum dijalankan di fase 0.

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
