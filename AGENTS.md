# WeCIC contributor guidance

- Laravel Rust is the application runtime. Routes and jobs live in `src/`, schema migrations in `database/migrations/`, and MiniJinja templates in `resources/views/`.
- Keep mobile API contracts and existing persisted data compatible. Use the Rust demo/E2E routes or sanitized fixtures, not live campus requests, in tests.
- Run `cargo fmt --all -- --check`, `cargo clippy --locked --all-targets -- -D warnings`, and relevant Cargo tests. For frontend changes, run `npm run build` and `npm run test:js`; browser tests use `npm run test:e2e`.
- Never commit `.env`, credentials, or live campus responses. See [DEPLOYMENT.md](DEPLOYMENT.md) for runtime configuration.
