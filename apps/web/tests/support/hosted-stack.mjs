// Everything the hosted browser tests need, on loopback (Story 66.2): the mock
// WorkOS and Siteverify server, the fake hosted API in front of the existing
// data mock, and `next dev` in hosted mode. Secrets are generated per run.
//
// Started by playwright.hosted.config.ts. `next dev` is required: a production
// server refuses the test overrides.

import { randomBytes } from "node:crypto";

import { startFakeApi } from "./fake-api.mjs";
import { startMockWorkOs } from "./mock-workos.mjs";
import { run, stopOnExit } from "./process-group.mjs";

const APP_PORT = Number(process.env.HOSTED_APP_PORT ?? 3100);
const WORKOS_PORT = APP_PORT + 1;
const API_PORT = APP_PORT + 2;
const DATA_PORT = APP_PORT + 3;

stopOnExit();

const workos = await startMockWorkOs({ appHostname: "localhost", port: WORKOS_PORT });
run("node", ["tests/e2e/mock-api-server.mjs"], { MOCK_API_PORT: String(DATA_PORT) });
const api = await startFakeApi({
  port: API_PORT,
  upstream: `http://127.0.0.1:${DATA_PORT}`,
  brand: "Northwind",
});
// The fake records every request; nothing reads that here.
setInterval(() => api.state.requests.splice(0), 10_000).unref();

run("node_modules/.bin/next", ["dev", "-p", String(APP_PORT)], {
  ANSEO_WEB_AUTH_MODE: "workos",
  ANSEO_API_BASE_URL: api.url,
  ANSEO_API_KEY: "",
  WORKOS_CLIENT_ID: workos.clientId,
  WORKOS_API_KEY: `sk_test_${randomBytes(16).toString("hex")}`,
  WORKOS_COOKIE_PASSWORD: randomBytes(32).toString("hex"),
  WORKOS_API_HOSTNAME: "127.0.0.1",
  WORKOS_API_HTTPS: "false",
  WORKOS_API_PORT: String(workos.port),
  WORKOS_ISSUER: workos.issuer,
  NEXT_PUBLIC_WORKOS_REDIRECT_URI: `http://localhost:${APP_PORT}/callback`,
  NEXT_PUBLIC_TURNSTILE_SITE_KEY: "test-site-key",
  TURNSTILE_SECRET_KEY: randomBytes(16).toString("hex"),
  TURNSTILE_SITEVERIFY_URL: `${workos.url}/turnstile/siteverify`,
  ANSEO_SELF_SERVE_PROVISIONING: process.env.ANSEO_SELF_SERVE_PROVISIONING ?? "",
});
