# syntax=docker/dockerfile:1
FROM node:22-bookworm-slim AS assets
WORKDIR /build
COPY package.json package-lock.json ./
RUN npm ci
COPY vite.config.js ./
COPY resources/ resources/
COPY public/ public/
ARG VITE_REVERB_APP_KEY=""
RUN npm run build

FROM rust:1.99-bookworm AS builder

RUN apt-get update \
    && apt-get install -y --no-install-recommends cmake pkg-config \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /build
COPY Cargo.toml Cargo.lock build.rs ./
COPY database/migrations/ database/migrations/
COPY src/ src/

ARG CARGO_FEATURES=""
ARG CARGO_NO_DEFAULT_FEATURES=false
RUN set -eu; \
    set -- --locked --release --bin wecic; \
    case "${CARGO_NO_DEFAULT_FEATURES}" in \
        true) set -- "$@" --no-default-features ;; \
        false) ;; \
        *) echo "CARGO_NO_DEFAULT_FEATURES must be true or false" >&2; exit 1 ;; \
    esac; \
    if [ -n "${CARGO_FEATURES}" ]; then set -- "$@" --features "${CARGO_FEATURES}"; fi; \
    cargo build "$@"

FROM debian:bookworm-slim AS runtime

RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates curl \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --system wecic \
    && useradd --system --gid wecic --home-dir /app --shell /usr/sbin/nologin wecic \
    && install -d -o wecic -g wecic /app/storage/app

WORKDIR /app
COPY --from=builder /build/target/release/wecic /usr/local/bin/wecic
COPY resources/views/ /app/resources/views/
COPY --from=assets /build/public/ /app/public/
COPY tests/fixtures/portal/ /app/tests/fixtures/portal/

USER wecic
ENV SERVER_HOST=0.0.0.0 SERVER_PORT=8000
EXPOSE 8000
HEALTHCHECK --interval=30s --timeout=5s --start-period=15s --retries=3 \
    CMD curl --fail --silent --show-error --max-time 4 http://127.0.0.1:8000/up || exit 1

ENTRYPOINT ["wecic"]
CMD ["serve", "--host", "0.0.0.0", "--port", "8000"]
