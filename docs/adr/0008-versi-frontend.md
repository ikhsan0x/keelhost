# ADR-0008: Versi stack frontend

- Status: proposed
- Tanggal: 2026-12-17
- Pengambil keputusan: Kevin

## Konteks

Blueprint v2 menulis "Svelte 5 + SvelteKit 2, adapter-static" dan meminta cek
versi terbaru di fase 0. Cek npm pada 17 Desember 2026:

| Paket | Terbaru | Catatan |
| --- | --- | --- |
| `svelte` | 5.61.1 | |
| `@sveltejs/kit` | 3.5.3 | 3.0.0 rilis 1 Oktober 2026; jalur 2.x masih ada (2.70.4) |
| `@sveltejs/adapter-static` | 4.0.1 | butuh Kit 3 |
| `vite` | 8.4.4 | |
| `typescript` | 7.0.2 | Kit 3 butuh `^6.0.0 \|\| ^7.1.0`, jadi dipakai 6.0.3 |

## Usulan

Pakai **SvelteKit 3.5.3** (bukan 2), karena itu rilis stabil terbaru dan
proyek baru tidak perlu migrasi nanti. Perbedaan yang terasa:

- Konfigurasi ada di `sveltekit({...})` di `vite.config.ts`;
  `svelte.config.js` tidak dibaca lagi.
- `$lib` diganti `#lib` lewat field `imports` di `package.json`, dengan
  ekstensi file di import.
- `tsconfig.json` meng-extend `$app/tsconfig`.

Kembali ke Kit 2 tetap mungkin (tag `version-2`), tetapi berarti
`svelte.config.js`, `$lib`, dan adapter-static 3.x.

## Keputusan

(Diisi saat status menjadi `accepted`.)

## Konsekuensi

- TypeScript dikunci ke 6.x sampai TS 7.1 stabil.
