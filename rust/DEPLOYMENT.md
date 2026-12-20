# Rust production deployment and cutover

Run commands from the repository root. The sidecar adds nginx and three Rust
processes to the existing PHP deployment; it does not start PHP, Horizon, the
PHP scheduler, the database, Redis, or Reverb. Keep those services running.

## Preflight

- Use Docker Compose 2.24+ (optional `env_file` syntax). By default nginx
  publishes plain HTTP on `127.0.0.1:8090` behind the existing TLS-terminating
  edge proxy, avoiding Reverb's `127.0.0.1:8080` listener. Override with
  `PROXY_BIND_HOST` and `PROXY_HTTP_PORT` only as needed; don't expose the
  plain HTTP listener publicly. At the edge, keep existing
  Reverb/WebSocket routing and upload limits, and configure trusted proxy hops
  so the apps see the real client and HTTPS scheme. The shipped nginx config
  forwards its own scheme; if the edge terminates TLS, configure the sidecar to
  forward the edge's normalized scheme only from that trusted hop. Verify HTTPS
  redirects, secure cookies and uploads before changing customer traffic.
- nginx proxies PHP to `host.docker.internal:8001`. Make that an existing PHP
  **HTTP** listener, not a PHP-FPM socket, or edit `php_backend` in
  `deploy/rust/nginx/conf.d/default.conf`. Host services must listen on a
  bridge-reachable address or use a reachable private service address. Do not
  expose the database or Redis publicly. Rust web listens on port 8000 inside
  Compose; the Rust processes share a volume for `/app/storage/app`, not PHP's
  storage. Check shared assets and file access before migrating any routes that
  depend on them.
- Before starting the Rust services, provision `portal-archive`,
  `notebook-uploads`, and `portal-outbox` under PHP's local private storage
  (`./storage/app/private` by default; set `PHP_PRIVATE_STORAGE_PATH` if PHP
  uses another host path). Compose fails if any source directory is missing.
  Use the same non-root UID for PHP and Rust so both can access private files
  and directories created by PHP. If PHP's UID differs from the image's
  `wecic` user, set `RUST_RUN_USER` to PHP's numeric `uid:gid` and ensure that
  user can also access the Rust named volume. Provision existing contents with
  the same access and verify writes as both service users before cutover.
- Copy `rust/.env.example` to a private file (`rust/.env` by default, or set
  `RUST_ENV_FILE` before invoking Compose). Set `APP_ENV=production`,
  `APP_DEBUG=false`, `PORTAL_DEMO=false`, the public HTTPS `APP_URL`, and
  `LOG_CHANNEL=stderr`. Inject production secrets at runtime, never into the
  image, build args or source control.

## Shared state

| Area | Checklist |
| --- | --- |
| Database | Set Rust `DB_CONNECTION` and `DATABASE_URL` for the same database as PHP (`DB_*` or `DB_URL` on the PHP side). Use MySQL or PostgreSQL in production. Back up and finish PHP migrations first: Rust's baseline no-ops when all 25 shared tables exist and rejects a partial baseline. Set `DB_QUEUE_FAILED_TABLE=rust_failed_jobs`; Rust's forward migration creates this separate table. Rehearse migrations on a copy; both runtimes record migrations in `migrations`. Never roll back database schema as part of traffic rollback. |
| Redis | Use `QUEUE_CONNECTION=redis` and a reachable `REDIS_URL` on the shared Redis service. Use distinct Rust `REDIS_DB` and `REDIS_CACHE_DB` values that don't collide with PHP; omit the database from the URL when using these selectors. For Redis deployments without logical DB selection, use a separate Redis endpoint. The worker reads the explicit Rust job queues (`sessions`, `default`, and `background`) as well as the connection's fallback queue (`RUST_QUEUE_NAME`, default `rust-default`). Never point this worker at PHP Horizon's Redis database: the queue names overlap, but the job formats differ. Rust 0.4.0 does not read `REDIS_QUEUE_RETRY_AFTER`; keep PHP's own tuning unchanged. |
| Sessions and cache | Use `SESSION_DRIVER=cookie` with a Rust-specific `SESSION_COOKIE`; use `CACHE_STORE=memory` for isolated cache or `redis` with a Rust cache DB and prefix. Stock Laravel Rust 0.4.0 DB session/cache formats aren't compatible with PHP. Keep login and its authenticated routes on the same runtime; reauthenticate when moving them. A request that reaches the wrong runtime returns unauthenticated without revoking the token in the shared database. |
| Private files | New local archive blobs and notebook uploads use the shared bind mounts. Rust still reads existing files from its named volume if they are absent on the shared disk; account erasure removes copies from both. Before routing legacy Rust files to PHP, copy the corresponding archive blobs and notebook uploads to shared storage: PHP does not read the Rust volume. |
| Outbox | While PHP owns outbox processing, set `PORTAL_OUTBOX_ENABLED=false` in the Rust environment. Stop PHP outbox processing before switching. The Rust worker can read existing database-queued attachments from the shared mount or legacy volume; the Rust HTTP outbox's encrypted queue files stay on the Rust volume. The runtimes use separate cache locks and must not process the same outbox concurrently. |
| Sanctum and encryption | Keep `SANCTUM_TOKEN_PREFIX=mycic_` (or the PHP site's configured prefix) and token expiry policy aligned; both use the shared `personal_access_tokens` table. Match PHP's `APP_KEY`, cipher (`APP_CIPHER`, normally AES-256-CBC) and `APP_PREVIOUS_KEYS`, plus `PORTAL_OWNER_KEY`/`PORTAL_PREVIOUS_OWNER_KEYS` if set. Verify token access and decryption in staging. Do not rotate keys during cutover. |

## Build, start and verify

```sh
# Choose the DB driver used by your deployment.
CARGO_NO_DEFAULT_FEATURES=true CARGO_FEATURES=postgres docker compose -f docker-compose.rust.yml build rust-web
# For MySQL, use CARGO_FEATURES=mysql. SQLite is the default (or select CARGO_FEATURES=sqlite);
# use it for isolated staging only, with DATABASE_URL pointing under /app/storage/app.

# After backup, PHP migration completion, and a successful staging rehearsal:
docker compose -f docker-compose.rust.yml run --rm --no-deps rust-web migrate --force
docker compose -f docker-compose.rust.yml up -d --no-build rust-web rust-worker rust-scheduler strangler-proxy
docker compose -f docker-compose.rust.yml ps
docker compose -f docker-compose.rust.yml logs --tail=50 rust-worker rust-scheduler
```

The worker consumes the queues on the isolated Rust Redis database, and
`schedule:work` should have one Rust replica. Verify both processes stay up
without errors and smoke-test actual job execution. Keep PHP Horizon and cron active.

Set `base=http://${PROXY_BIND_HOST:-127.0.0.1}:${PROXY_HTTP_PORT:-8090}` and set `site` to the
hostname in `APP_URL` (for example, `mycic.example.ac.id`). Send that Host
header when probing the local proxy: Rust's normal routes reject untrusted hosts.

| Command | Expected |
| --- | --- |
| `curl -fsS "$base/proxy-health"` | `OK`: nginx liveness only |
| `curl -fsSi -H "Host: $site" "$base/up"` | 200 from `php_backend` |
| `curl -fsSi -H "Host: $site" "$base/rust/up"` | 200 from `rust_backend`, rewritten to Rust `/up` (also the web container health check) |
| `curl -fsSi -H "Host: $site" "$base/api/v1/health"` | 200 from `rust_backend`, JSON with `"runtime":"laravel-rust"` |
| `curl -fsSi -H "Host: $site" "$base/rust/status"` | 200 from `rust_backend`, rendered Rust HTML |

These HTTP probes don't verify DB or Redis operations. Verify those independently
and exercise representative PHP routes through nginx before putting it on the
traffic path. Use `X-Served-By` and the JSON access log to verify ownership.

## Stage traffic and roll back

1. Put nginx behind the TLS edge with the shipped map: Rust serves only the
   health/status probes, and PHP serves existing traffic.
2. After route and auth parity are tested in staging, move the auth/session
   group alongside any routes that require its session contract. Do not split
   a browser login flow across incompatible session stores.
3. Move the dashboard/academic/class group after read and auth smoke tests,
   then finance, notifications, archive and notebooks one group at a time.
   Require end-to-end checks for every method and subpath in a group, including
   writes, jobs and any rollback data compatibility. These groups are **not**
   served by Rust yet; keep them on PHP until their migrations ship.
4. For each change save the known-good
   `deploy/rust/nginx/conf.d/strangler-routes.conf` outside the included
   directory, change only the validated group's backend, then test and reload:

   ```sh
   docker compose -f docker-compose.rust.yml exec -T strangler-proxy \
     sh -c 'nginx -t && nginx -s reload'
   ```

   Watch status codes, latency, auth failures and the selected backend before
   promoting another group.
5. **Rollback:** restore the known-good route map (or set affected groups to
   `php_backend`) and run the same test-and-reload command. Don't restart nginx
   or PHP: the reload starts new workers with the reverted map and lets old
   workers drain in-flight requests. Keep Rust up until they drain; return
   traffic at the TLS edge to the original PHP listener if the proxy is
   unavailable. No request is automatically replayed across runtimes. The
   dedicated `/rust/up` probe remains available while Rust is up; PHP may return
   404 for Rust-only routes if you map them back. Leave DB schema, keys, and PHP
   Horizon/cron unchanged.
