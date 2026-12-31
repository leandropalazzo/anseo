import { defineConfig, devices } from "@playwright/test";

// Ports are overridable so several checkouts can run the suite side by side
// without reusing (or fighting over) each other's servers:
//   PLAYWRIGHT_WEB_PORT  dashboard dev server port (default 3000)
//   MOCK_API_PORT        mock API backend port (default 8787; also read by
//                        tests/e2e/mock-api-server.mjs and tests/e2e/ports.ts)
// The defaults are what CI uses.
function port(name: string, fallback: number): number {
  const raw = process.env[name];
  if (raw === undefined || raw === "") return fallback;
  const value = Number(raw);
  if (!Number.isInteger(value) || value < 1 || value > 65535) {
    throw new Error(`${name} must be a TCP port between 1 and 65535, got "${raw}"`);
  }
  return value;
}

const WEB_PORT = port("PLAYWRIGHT_WEB_PORT", 3000);
const MOCK_API_PORT = port("MOCK_API_PORT", 8787);
const MOCK_API_ORIGIN = `http://127.0.0.1:${MOCK_API_PORT}`;

export default defineConfig({
  testDir: "./tests/e2e",
  // Exclude developer/ops specs that require an external running stack
  // (dashboard + API + seeded data). They opt in via
  // PLAYWRIGHT_INCLUDE_CAPTURE=1 — see apps/web/tests/e2e/capture-screenshots.spec.ts.
  testIgnore: process.env.PLAYWRIGHT_INCLUDE_CAPTURE
    ? undefined
    : ["**/capture-screenshots.spec.ts"],
  fullyParallel: true,
  forbidOnly: !!process.env.CI,
  retries: process.env.CI ? 2 : 0,
  workers: process.env.CI ? 4 : undefined,
  reporter: process.env.CI
    ? [["html", { open: "never" }], ["github"], ["list"]]
    : [["list"], ["html", { open: "never" }]],
  timeout: 30_000,
  expect: { timeout: 5_000 },
  use: {
    baseURL: process.env.PLAYWRIGHT_BASE_URL ?? `http://localhost:${WEB_PORT}`,
    trace: "retain-on-failure",
    screenshot: "only-on-failure",
    video: "retain-on-failure",
  },
  projects: [
    {
      name: "chromium",
      use: { ...devices["Desktop Chrome"] },
    },
  ],
  webServer: process.env.PLAYWRIGHT_SKIP_WEBSERVER
    ? undefined
    : [
        // (1) Lightweight mock API backend. The dashboard pages SSR-fetch the
        // OpenGEO API; Playwright page.route() can't intercept server-side
        // fetches, so we run a canned-JSON backend and point the dev server's
        // ANSEO_API_BASE_URL at it (below) so SSR returns spec-satisfying data.
        {
          command: "node tests/e2e/mock-api-server.mjs",
          url: `${MOCK_API_ORIGIN}/healthz`,
          reuseExistingServer: !process.env.CI,
          timeout: 30_000,
          env: { MOCK_API_PORT: String(MOCK_API_PORT) },
        },
        // (2) The Next.js dev server, with its API base pointed at the mock.
        {
          command: `pnpm dev --port ${WEB_PORT}`,
          url: `http://localhost:${WEB_PORT}`,
          reuseExistingServer: !process.env.CI,
          timeout: 120_000,
          env: {
            // 127.0.0.1 (not localhost): on dual-stack CI runners undici would
            // resolve `localhost` to ::1 first and miss the IPv4 mock backend.
            ANSEO_API_BASE_URL: MOCK_API_ORIGIN,
            ANSEO_API_KEY: "e2e-test-key",
          },
        },
      ],
});
