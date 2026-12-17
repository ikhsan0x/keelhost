# Threat model: keelhost-helper (fase 0)

Asumsi desain: suatu saat penyerang mendapat eksekusi kode di sebuah app, atau
membobol proses panel `keelhost`. Helper root harus tetap menjadi kontrol
kedua yang independen.

## Batas kepercayaan

```text
browser ──HTTPS──> keelhost (non-root) ──/run/keelhost/helper.sock──> keelhost-helper (root)
                                                                        │
                                       /run/keelhost/caddy-admin.sock <─┘ (0600, caddy/root saja)
container app ──(tidak punya akses ke /run/keelhost, tidak di-mount)
```

## Ancaman dan kontrol

| Ancaman | Kontrol di spike | Status |
| --- | --- | --- |
| Proses lokal lain mengirim perintah ke helper | `SO_PEERCRED` + allowlist UID; socket 0660 grup `keelhost`, dibuat dengan umask 0177 | Ada + tes |
| Panel dibobol mengirim argumen jahat (0.0.0.0, metadata IP, path, shell) | Tipe tervalidasi di `kh-protocol`; tidak ada field alamat/path/perintah bebas; invarian helper; dial target diturunkan helper | Ada + tes |
| Panel dibobol membajak domain app lain | Cek konflik host terhadap semua route sebelum apply | Ada + tes |
| Panel dibobol menimpa route di luar milik Keelhost | Route id diturunkan helper dengan prefix `kh-route-` | Ada + tes |
| Pesan rusak/raksasa membuat helper crash atau OOM | Batas frame 64 KiB dicek sebelum alokasi, `deny_unknown_fields`, `forbid(unsafe_code)`, proptest + 2 target fuzz | Ada; fuzz belum dijalankan lama |
| Peer lambat memblok helper | Timeout I/O 5 dtk, maks. 32 request per koneksi | Ada |
| Caddy admin API diakses dari container/proses lain | Admin hanya di Unix socket 0600 | Konfigurasi ada, belum diuji di Caddy asli |
| Respons Caddy jahat/rusak | Parser HTTP kecil dengan batas 1 MiB, target fuzz | Ada |
| Panel dibobol memalsukan approval operasi destruktif | Assertion passkey atas hash operasi, diverifikasi helper | Belum (fase 4) |
| Peningkatan hak lewat unit systemd helper | `CapabilityBoundingSet`, `RestrictAddressFamilies=AF_UNIX AF_NETLINK`, `SystemCallFilter=@system-service` | Unit ditulis, belum diuji di host |

## Di luar cakupan fase 0

Firewall/nftables, Docker, backup, rantai rilis dan auth panel punya kontrol
di blueprint tetapi belum ada kodenya.
