// Real-API end-to-end test (Story 66.2): `pnpm test:e2e:real-api`.
// See tests/support/real-stack.mjs for what it needs.

import { defineConfig, devices } from "@playwright/test";

const APP_PORT = Number(process.env.REAL_APP_PORT ?? 3200);

export default defineConfig({
  testDir: "./tests/e2e-real",
  // One seeded database and one dev server: run in order.
  workers: 1,
  forbidOnly: !!process.env.CI,
  reporter: [["list"]],
  timeout: 90_000,
  expect: { timeout: 20_000 },
  use: { baseURL: `http://localhost:${APP_PORT}`, trace: "retain-on-failure" },
  projects: [{ name: "chromium", use: { ...devices["Desktop Chrome"] } }],
  webServer: {
    command: "node tests/support/real-stack.mjs",
    url: `http://localhost:${APP_PORT}/api/health`,
    reuseExistingServer: false,
    // SIGTERM lets the stack stop the API and `next dev` with it.
    gracefulShutdown: { signal: "SIGTERM", timeout: 15_000 },
    timeout: 180_000,
  },
});
