# WeCIC

WeCIC (MyCIC) adalah aplikasi web dan mobile untuk portal mahasiswa CIC. Backend aplikasi berjalan dengan Laravel Rust; web menggunakan MiniJinja, JavaScript, dan Vite, sedangkan aplikasi mobile Expo ada di `mobile/`.

## Mulai lokal

Prasyarat: Rust 1.99+, Node.js 22+, dan Redis untuk antrean serta cache bersama.

```sh
cp .env.example .env
cargo run -- key:generate
cargo run -- migrate
npm ci
npm run build
cargo run -- serve --host 127.0.0.1 --port 8000
```

Buka alamat di `APP_URL`. Konfigurasi bawaan memakai SQLite dan Redis lokal. Untuk mencoba UI tanpa akun kampus, aktifkan `PORTAL_DEMO=true` di lingkungan `local`; mode demo memakai fixture yang sudah disanitasi. Untuk menjalankan pekerjaan latar belakang, gunakan `cargo run -- queue:work redis --queue=sessions,default,background` dan `cargo run -- schedule:work` di proses terpisah. Lihat [deployment](DEPLOYMENT.md) untuk WebSocket, konfigurasi produksi, dan cutover.

Realtime tidak aktif secara bawaan. Untuk mengujinya, jalankan Soketi di `127.0.0.1:8080` dengan kredensial `REVERB_APP_*` yang sama, set `BROADCAST_CONNECTION=reverb`, isi `VITE_REVERB_APP_KEY` dengan `REVERB_APP_KEY`, lalu aktifkan baris `VITE_REVERB_HOST`, `VITE_REVERB_PORT`, dan `VITE_REVERB_SCHEME` di `.env`. Bangun ulang aset dengan `npm run build` dan mulai ulang server dan worker.

## Struktur

- `src/` — server, API, antrean, scheduler, dan integrasi portal
- `database/migrations/` — skema database, dikelola Rust
- `resources/` dan `public/` — template MiniJinja, bundle web, dan aset PWA
- `tests/` — tes Rust, JavaScript, browser, dan fixture
- `mobile/` — aplikasi Expo; lihat [panduan mobile](docs/mobile.md)

## Verifikasi

```sh
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked --all-targets
npm run test:js
npm run test:e2e
```

Tes browser membutuhkan Google Chrome dan menjalankan server Rust sendiri dalam mode `e2e`. Gunakan `PLAYWRIGHT_CHROME_PATH` jika Chrome terpasang di lokasi nonstandar.

[Arsitektur](docs/architecture.md) · [Kontrak API](docs/api.md) · [Deployment](DEPLOYMENT.md)
