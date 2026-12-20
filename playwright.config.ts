import { defineConfig } from '@playwright/test';
import { readFileSync } from 'node:fs';
import { parseEnv } from 'node:util';

/**
 * Browser tests (`npm run test:e2e`, which runs `npm run build` first). They
 * run in the installed Google Chrome (nothing is downloaded) against
 * the Rust server in the isolated .env.e2e environment:
 * every /api/* request is mocked in the browser, the server never reaches
 * the campus portal, and the e2e routes sign a fake student in. The pages
 * run the built bundle (public/build); tests/e2e/support/global-setup.ts
 * stops the run when it is older than its sources.
 */
export default defineConfig({
    testDir: 'tests/e2e',
    outputDir: 'test-results/e2e',
    globalSetup: './tests/e2e/support/global-setup.ts',
    fullyParallel: false,
    workers: 1,
    retries: 0,
    timeout: 30_000,
    expect: { timeout: 10_000 },
    reporter: 'list',
    use: {
        baseURL: 'http://127.0.0.1:8000',
        channel: 'chrome',
        launchOptions: { executablePath: process.env.PLAYWRIGHT_CHROME_PATH },
        headless: true,
        locale: 'id-ID',
        timezoneId: 'Asia/Jakarta',
        // page.route() never sees what a service worker fetches; the specs
        // mock every request, so the app's worker stays off.
        serviceWorkers: 'block',
        trace: 'retain-on-failure',
    },
    webServer: {
        command: 'cargo run --locked -- serve --host 127.0.0.1 --port 8000',
        url: 'http://127.0.0.1:8000/up',
        env: parseEnv(readFileSync(new URL('./.env.e2e', import.meta.url), 'utf8')),
        reuseExistingServer: false,
        timeout: 180_000,
    },
});
