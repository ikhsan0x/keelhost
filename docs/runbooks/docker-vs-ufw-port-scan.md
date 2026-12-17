# Runbook: port scan Docker vs UFW (spike fase 0)

Tujuan: membuktikan di VPS 1 GB nyata bahwa (1) port yang di-publish Docker ke
`0.0.0.0` lolos dari UFW "deny incoming", dan (2) perbaikan Keelhost menutupnya:
publish hanya ke `127.0.0.1` dan aturan drop di chain `DOCKER-USER`.

Spike ini belum dijalankan; butuh VPS sungguhan dan mesin kedua untuk scan.

## Yang dibutuhkan

- VPS baru yang boleh dibuang: Ubuntu 24.04, 1 GB RAM, IP publik. Jangan pakai
  server produksi; skrip mengubah UFW dan iptables.
- Docker terpasang (`curl -fsSL https://get.docker.com | sh`).
- Mesin kedua di luar VPS (laptop) dengan `bash`, idealnya juga `nmap`.
- Skrip: `tests/security/docker-ufw-portscan.sh` (salin ke kedua mesin).

## Langkah

1. Di VPS, sebagai root: `./docker-ufw-portscan.sh server`
   Menyalakan UFW (deny incoming, allow 22) dan dua container nginx:
   port 18080 di-publish ke `0.0.0.0`, port 18081 ke `127.0.0.1`.
2. Dari laptop: `./docker-ufw-portscan.sh scan <ip-vps>`
   Yang diharapkan menurut dokumentasi Docker: 18080 **open** walau UFW deny,
   18081 closed.
3. Di VPS: `./docker-ufw-portscan.sh fix`
   Menambah `iptables -I DOCKER-USER -i <iface-publik> -m conntrack --ctstate NEW -j DROP`.
4. Dari laptop, scan lagi. Yang diharapkan: 18080 closed/filtered.
5. Di VPS: `./docker-ufw-portscan.sh cleanup`, lalu hapus VPS.

## Yang dicatat

Tempel ke ADR-0006 (bagian Keputusan) atau ke issue:

- Versi Docker dan UFW (dicetak oleh langkah 1).
- Output scan langkah 2 dan 4.
- Apakah ada lalu lintas sah yang ikut terblokir (mis. container yang
  butuh koneksi masuk dari luar — seharusnya tidak ada, karena trafik
  publik lewat Caddy di host).

## Catatan

- Di implementasi Keelhost, helper menulis aturan ini lewat nftables
  (bukan `iptables` manual) dan menolak `ports: 0.0.0.0:*` di preflight.
- Ini juga akan menjadi tes E2E per rilis (`tests/e2e/`).
