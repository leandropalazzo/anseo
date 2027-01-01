// Hosted-mode browser tests (Story 66.2): `pnpm test:e2e:hosted`.

import { defineConfig, devices } from "@playwright/test";

const APP_PORT = Number(process.env.HOSTED_APP_PORT ?? 3100);

export default defineConfig({
  testDir: "./tests/e2e-hosted",
  // One dev server and one stateful mock: run in order.
  workers: 1,
  forbidOnly: !!process.env.CI,
  reporter: [["list"]],
  timeout: 90_000,
  expect: { timeout: 20_000 },
  use: {
    baseURL: `http://localhost:${APP_PORT}`,
    trace: "retain-on-failure",
    screenshot: "only-on-failure",
  },
  projects: [{ name: "chromium", use: { ...devices["Desktop Chrome"] } }],
  webServer: {
    command: "node tests/support/hosted-stack.mjs",
    url: `http://localhost:${APP_PORT}/api/health`,
    reuseExistingServer: false,
    // Without this Playwright sends SIGKILL, which the stack cannot forward
    // to the servers it started.
    gracefulShutdown: { signal: "SIGTERM", timeout: 15_000 },
    timeout: 180_000,
  },
});
