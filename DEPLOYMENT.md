# Deployment WeCIC

The production stack is Laravel Rust (web/API, Redis worker and scheduler), nginx, and Soketi for Pusher-compatible WebSockets. It does not run or require PHP. Provision the database and Redis separately and back up both the database and private storage.

## Configure and start

1. Put configuration in `.env` (or supply the same file to Compose with `--env-file` and set `RUST_ENV_FILE` to its path). Set `APP_ENV=production`, `APP_DEBUG=false`, the public `APP_URL`, `APP_KEY`, `DATABASE_URL`, and `REDIS_URL`. Use the same environment for all three Rust processes and set `SESSION_DRIVER=cookie`. Compose sets `QUEUE_CONNECTION=redis` and `CACHE_STORE=redis`; set both explicitly if deploying without Compose. Select Redis databases for the Rust queue and cache that are distinct from the old runtime.
2. Set `REVERB_APP_ID`, `REVERB_APP_KEY`, and `REVERB_APP_SECRET` for the Pusher protocol. Only the key is public. Compose sets `BROADCAST_CONNECTION=reverb`, builds the browser bundle with that key, configures Soketi with the same credentials and publishes events internally. Set `BROADCAST_CONNECTION=reverb` explicitly if deploying without Compose. The public TLS edge must forward WebSocket upgrades to nginx at `/app/`. Mobile clients use `APP_URL` as their public WebSocket origin unless `PORTAL_REALTIME_PUBLIC_URL` is set. Rebuild when the public key changes. The `REVERB_*` names are Laravel Rust configuration; no PHP Reverb service runs.
3. Choose the DB feature for the Docker build (SQLite is the default for local use). Use MySQL or PostgreSQL in production. Use a single scheduler. nginx binds to localhost by default; use a TLS edge and limit direct access to the Compose listener. Configure `TRUSTED_PROXIES` for the trusted proxy network.

```sh
# Example for PostgreSQL. Use CARGO_FEATURES=mysql for MySQL.
CARGO_NO_DEFAULT_FEATURES=true CARGO_FEATURES=postgres docker compose -f docker-compose.rust.yml build rust-web
docker compose -f docker-compose.rust.yml run --rm --no-deps rust-web migrate --force
docker compose -f docker-compose.rust.yml up -d --no-build
docker compose -f docker-compose.rust.yml ps
docker compose -f docker-compose.rust.yml logs --tail=50 rust-web rust-worker rust-scheduler websocket
```

Verify `/up`, `/api/v1/health`, `/login`, the browser bundle and PWA assets, an authenticated private WebSocket subscription on web and mobile, and execution of a representative queued job. `/proxy-health` checks nginx only.

## One-time cutover from Laravel PHP

1. Rehearse against an isolated copy of the production database and private files. Back up the live database, Redis state and private files before switching. Keep the deployed schema complete: the Rust baseline creates all 25 shared tables only on an empty DB, accepts the complete legacy schema, and rejects a partial schema. A partial legacy DB must be brought to the final legacy schema using the previous release before cutover. Do not drop or rebuild live tables.
2. Stop incoming writes and the old scheduler; let PHP workers drain pending and reserved jobs, then stop those workers. Do not send PHP job payloads to Rust. Keep outbox processing on only one runtime at a time.
3. Preserve archive files, notebook uploads and outbox attachments (including relative paths and ownership). Copy `portal-archive/`, `notebook-uploads/`, and `portal-outbox/` from the old private storage into the Rust disk's private directory without overwriting newer Rust copies. Preserve the existing Rust volume. If files cannot be copied before switch, mount the legacy root into **all three Rust services** and set `PORTAL_SHARED_PRIVATE_ROOT` to its container path. Reads fall back to the Rust disk; then consolidate storage during maintenance and remove the override.
4. Preserve the production app and owner keys (including previous keys), cipher and token prefix. Run Rust migrations against the upgraded DB; keep `DB_QUEUE_FAILED_TABLE=rust_failed_jobs` rather than reusing the legacy failed job table. Move traffic to Rust only after smoke tests.
5. Ask browser and mobile users to sign in again; old session/cache entries are not imported. Verify existing archives, notebooks, notifications and outbox records after re-login. If reverting traffic to the previous release, stop Rust writes and workers first; do not automatically roll back the database.

## Operational changes

The PHP Horizon dashboard, Log Viewer and Scramble-generated API UI are retired. Use the Rust queue CLI (`queue:failed`), container logs, and the maintained [API contract](docs/api.md).
