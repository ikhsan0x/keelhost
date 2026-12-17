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

## Update: protocol v2 (phase 1)

Phase 1 bumps `PROTOCOL_VERSION` to 2. A v1 peer gets `unsupported_version`.

New operations, all with typed arguments and helper-side invariants:

| Operation | Arguments | What the helper does |
|---|---|---|
| `caddy.remove_route` | `app` | `DELETE /id/kh-route-<app>`; unknown id means `existed: false`. |
| `docker.pull_image` | `image` (`ImageRef`) | Pulls through the Engine API, checks the progress stream for errors, returns the content digest. |
| `docker.ensure_network` | `app` | Creates bridge network `kh-net-<app>` with Keelhost labels if missing. |
| `docker.run_app` | `app`, `deployment`, digest-pinned `image`, `container_port`, `host_port`, `limits`, `env` | Creates `kh-app-<app>-d<deployment>` with fixed hardening, reads it back, verifies it, then starts it. On any failure the container is force-removed. |
| `docker.remove_app_container` | `app`, `deployment` | Force-removes the container (never its volumes) if it carries Keelhost labels for that app. |
| `docker.app_status` | `app`, `deployment` | State, restart count, OOM flag; `missing` if absent. |

Rules that hold for every Docker operation:

- The helper derives every name (`kh-app-…`, `kh-net-…`) itself. The request
  never names a container, network, path, mount or capability.
- `docker.run_app` has no field for privileged mode, extra capabilities, bind
  mounts, host networking or devices, so none can be requested. The container
  always gets `CapDrop: ALL`, `no-new-privileges`, a read-only root filesystem,
  a 64 MiB `noexec` tmpfs on `/tmp`, memory (= memory+swap), CPU and pids
  limits, the `local` log driver (10 MB × 3), `Init`, and a single port
  published on `127.0.0.1` inside the app port range (default 20000–29999).
- Only digest-pinned images run, so what was pulled and checked is what runs.
- After create, the helper inspects the container and refuses to start it if
  the daemon reports anything weaker (privileged, added capabilities, a port
  bound beyond loopback, bind mounts, a host namespace, missing limits).
- Remove and status only act on containers labelled `keelhost.managed=true`
  with the matching `keelhost.app`, so the panel cannot use them on other
  containers on the host.
- A Caddy route may only target a loopback port inside the app port range.
  Caddy runs on the host and cannot resolve container names, so deployments
  use `Upstream::Loopback` with the port the helper published.

Deferred: the passkey-signed approval for destructive operations arrives with
phase 4; until then the panel's own policy gate (TOTP step-up) is the check.
Host firewall rules (`DOCKER-USER` drops for the metadata address and for
traffic from app networks to the host) are installed by a static script and
unit at install time, not by a helper operation.
