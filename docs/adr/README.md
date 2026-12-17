# Architecture Decision Records

Satu file per keputusan. Status: `proposed` (usulan, belum diputuskan),
`accepted`, `superseded by ADR-XXXX`, atau `rejected`.

| ADR | Judul | Status |
| --- | --- | --- |
| [0001](0001-model-dua-proses.md) | Model dua proses: panel non-root + helper root | proposed |
| [0002](0002-lisensi.md) | Lisensi: AGPL-3.0 atau Apache-2.0 | proposed |
| [0003](0003-monetisasi.md) | Model monetisasi | proposed |
| [0004](0004-provider-llm-default.md) | Provider LLM default | proposed |
| [0005](0005-php-wordpress.md) | PHP/WordPress: template container atau PHP-FPM native | proposed |
| [0006](0006-docker-rootless.md) | Docker rootful vs rootless | proposed |
| [0007](0007-protokol-helper.md) | Protokol panel ↔ helper | proposed |
| [0008](0008-versi-frontend.md) | Versi stack frontend (SvelteKit 3) | proposed |

Untuk menerima sebuah ADR: ubah statusnya menjadi `accepted`, isi tanggal dan
bagian "Keputusan", lalu commit dengan pesan `docs(adr): accept ADR-XXXX`.

Template: [`0000-template.md`](0000-template.md).
