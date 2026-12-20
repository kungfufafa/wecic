# Arsitektur WeCIC

WeCIC memakai Laravel Rust sebagai satu-satunya backend. Web dirender oleh MiniJinja; Vite membangun CSS dan JavaScript, dan aset PWA dilayani dari `public/`. Aplikasi Expo memakai API yang sama, dengan bearer token.

| Bagian | Lokasi |
| --- | --- |
| Bootstrap, konfigurasi, dan route | `src/app.rs`, `src/config/`, `src/routes/` |
| Autentikasi dan sesi portal | `src/auth/`, `src/http/middleware/`, `src/portal/` |
| Ekstraksi dan sinkronisasi | `src/extractors/`, `src/snapshots/`, `src/jobs/` |
| Notebook, dokumen, dan AI | `src/notebook/` |
| Antrean, pembersihan, dan scheduler | `src/jobs/`, `src/console/` |
| Web dan PWA | `resources/views/`, `resources/js/`, `resources/css/`, `public/` |
| Skema | `database/migrations/` |

Browser memakai cookie sesi. Web, worker, dan scheduler berbagi Redis untuk cache dan antrean. Rust mempertahankan format data yang sudah tersimpan, termasuk arsip dan kolom terenkripsi, namun tidak memakai penyimpanan sesi lama. Snapshot dan arsip menyediakan data baca saat portal kampus tidak tersedia. WebSocket Pusher-compatible memberi kabar sinkronisasi, notifikasi, dan progres unggah; klien tetap memakai API untuk membaca status.

Lihat [API](api.md), [mobile](mobile.md), dan [deployment](../DEPLOYMENT.md).
