# ADR-0006: Docker rootful vs rootless

- Status: proposed
- Tanggal: 2026-12-17
- Pengambil keputusan: Kevin

## Konteks

Docker rootless lebih aman, tetapi port < 1024, cgroup limits dan performa
I/O lebih rumit. Selain itu, port yang di-publish Docker melewati UFW karena
NAT terjadi sebelum aturan UFW (dokumentasi Docker, "Packet filtering and
firewalls").

## Opsi

1. **Rootful + aturan v2** untuk MVP.
2. **Rootless** sebagai default.

## Rekomendasi

Opsi 1 untuk MVP, rootless sebagai opsi eksperimental (rekomendasi blueprint).
Aturan v2 yang wajib menyertai rootful:

- Container hanya publish ke `127.0.0.1`; trafik publik selalu lewat Caddy.
  Helper menolak `0.0.0.0:*` kecuali disetujui.
- Helper menulis aturan di chain `DOCKER-USER` (nftables), termasuk drop ke
  `169.254.169.254` / `fd00:ec2::254` dan ke IP host.
- `userns-remap`, `icc=false`, `cap_drop: ALL`, `no-new-privileges`, rootfs
  read-only, limit CPU/RAM/pids/log.
- Port scan eksternal sebagai tes E2E setiap rilis
  (`tests/security/docker-ufw-portscan.sh`, runbook
  `docs/runbooks/docker-vs-ufw-port-scan.md`).

## Keputusan

(Diisi saat status menjadi `accepted`, setelah hasil port scan di VPS 1 GB.)

## Konsekuensi

- Hasil spike port scan (belum dijalankan) menjadi bukti untuk keputusan ini.
