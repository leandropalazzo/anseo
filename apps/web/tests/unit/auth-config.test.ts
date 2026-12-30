// @vitest-environment node
// Story 66.2: the two modes, and refusing to start on unsafe settings.

import { randomBytes } from "node:crypto";
import { readdirSync } from "node:fs";
import path from "node:path";

import { afterEach, describe, expect, it, vi } from "vitest";

import { getAuthMode, sharedApiKey, validateAuthConfig } from "@/lib/auth/mode";
import { isHostedUnavailable, PUBLIC_FILES, safeReturnPath } from "@/lib/auth/paths";

const hostedEnv = (extra: Record<string, string | undefined> = {}) => ({
  ANSEO_WEB_AUTH_MODE: "workos",
  WORKOS_CLIENT_ID: "client_test",
  WORKOS_API_KEY: randomBytes(16).toString("hex"),
  WORKOS_COOKIE_PASSWORD: randomBytes(32).toString("hex"),
  NEXT_PUBLIC_WORKOS_REDIRECT_URI: "https://app.example.test/callback",
  TURNSTILE_SECRET_KEY: randomBytes(16).toString("hex"),
  NEXT_PUBLIC_TURNSTILE_SITE_KEY: "site-key",
  NODE_ENV: "production",
  ...extra,
});

afterEach(() => {
  vi.unstubAllEnvs();
  vi.restoreAllMocks();
});

describe("mode selection", () => {
  it("is self-host when nothing is configured", () => {
    expect(getAuthMode({})).toBe("selfhost");
    expect(validateAuthConfig({ ANSEO_WEB_AUTH_MODE: "" })).toBe("selfhost");
  });

  it("refuses WorkOS settings without the mode, and unknown modes", () => {
    for (const env of [
      { WORKOS_CLIENT_ID: "client_test" },
      { NEXT_PUBLIC_WORKOS_REDIRECT_URI: "https://app.example.test/callback" },
      { ANSEO_WEB_AUTH_MODE: "WorkOS" },
      { ANSEO_WEB_AUTH_MODE: "none" },
    ]) {
      expect(() => getAuthMode(env)).toThrow();
    }
  });

  it("never exposes the shared key in hosted mode", () => {
    vi.stubEnv("ANSEO_API_KEY", "shared");
    expect(sharedApiKey()).toBe("shared");
    vi.stubEnv("ANSEO_WEB_AUTH_MODE", "workos");
    expect(sharedApiKey()).toBeUndefined();
  });
});

describe("hosted configuration fails closed", () => {
  it("accepts a complete configuration", () => {
    expect(validateAuthConfig(hostedEnv())).toBe("workos");
  });

  it.each([
    "WORKOS_CLIENT_ID",
    "WORKOS_API_KEY",
    "WORKOS_COOKIE_PASSWORD",
    "NEXT_PUBLIC_WORKOS_REDIRECT_URI",
    "TURNSTILE_SECRET_KEY",
    "NEXT_PUBLIC_TURNSTILE_SITE_KEY",
  ])("requires %s", (name) => {
    expect(() => validateAuthConfig(hostedEnv({ [name]: undefined }))).toThrow(name);
  });

  it("refuses a short cookie password without quoting it", () => {
    const short = randomBytes(15).toString("hex");
    let message = "";
    try {
      validateAuthConfig(hostedEnv({ WORKOS_COOKIE_PASSWORD: short }));
    } catch (error) {
      message = (error as Error).message;
    }
    expect(message).toContain("at least 32");
    expect(message).not.toContain(short);
  });

  it.each([
    { NEXT_PUBLIC_WORKOS_REDIRECT_URI: "http://app.example.test/callback" },
    { NEXT_PUBLIC_WORKOS_REDIRECT_URI: "https://app.example.test/other" },
    { WORKOS_COOKIE_SAMESITE: "none" },
    { WORKOS_COOKIE_SAMESITE: "strict" },
    { WORKOS_API_HOSTNAME: "127.0.0.1" },
    { WORKOS_API_HTTPS: "false" },
    { WORKOS_API_PORT: "9000" },
    { TURNSTILE_SITEVERIFY_URL: "http://127.0.0.1:1/turnstile" },
  ])("refuses %o in production", (extra) => {
    expect(() => validateAuthConfig(hostedEnv(extra))).toThrow();
  });

  it("allows only loopback overrides outside production", () => {
    const local = { NODE_ENV: "test", NEXT_PUBLIC_WORKOS_REDIRECT_URI: "http://localhost:3000/callback" };
    expect(
      validateAuthConfig(
        hostedEnv({
          ...local,
          WORKOS_API_HOSTNAME: "127.0.0.1",
          WORKOS_API_HTTPS: "false",
          WORKOS_API_PORT: "9000",
          TURNSTILE_SITEVERIFY_URL: "http://127.0.0.1:9000/turnstile/siteverify",
        }),
      ),
    ).toBe("workos");
    for (const extra of [
      { WORKOS_API_HOSTNAME: "evil.example" },
      { WORKOS_API_HTTPS: "false" },
      { TURNSTILE_SITEVERIFY_URL: "https://evil.example/verify" },
    ]) {
      expect(() => validateAuthConfig(hostedEnv({ ...local, ...extra }))).toThrow();
    }
  });

  it("stops the server at startup", async () => {
    vi.stubEnv("NEXT_RUNTIME", "nodejs");
    vi.stubEnv("ANSEO_WEB_AUTH_MODE", "workos");
    const exit = vi.spyOn(process, "exit").mockImplementation((() => undefined) as never);
    const log = vi.spyOn(console, "error").mockImplementation(() => {});
    const { register } = await import("@/instrumentation");
    await register();
    expect(exit).toHaveBeenCalledWith(1);
    expect(log.mock.calls[0]?.[0]).toContain("refusing to start");
  });
});

describe("return paths", () => {
  it.each([
    "//evil.example",
    "/\\evil.example",
    "https://evil.example",
    "/%2F%2Fevil.example",
    "/%5Cevil.example",
    "/%5c%5cevil.example",
    "/\tevil",
    "javascript:alert(1)",
    "//evil.example/path",
    "///evil.example",
    "\\\\evil.example",
    "/.//evil.example",
    "/%2f%2fevil.example",
    "http://127.0.0.1:3999/runs",
    "%2F%2Fevil.example",
    "evil.example",
    "/login",
    "/logout",
    "/api/projects",
    "",
    null,
  ])("replaces %s with /", (raw) => {
    expect(safeReturnPath(raw)).toBe("/");
  });

  it("keeps a same-origin page and its query", () => {
    expect(safeReturnPath("/runs/abc?tab=a&_rsc=x")).toBe("/runs/abc?tab=a");
  });
});

describe("static lists", () => {
  it("covers every file in public/", () => {
    for (const file of readdirSync(path.resolve(__dirname, "../../public"))) {
      expect(PUBLIC_FILES).toContain(`/${file}`);
    }
  });

  it("marks self-host screens unavailable and keeps the rest", () => {
    for (const page of ["/analytics", "/setup", "/setup/clickhouse/connect", "/marketplace/x", "/dev", "/mcp/tool"]) {
      expect(isHostedUnavailable(page)).toBe(true);
    }
    for (const page of ["/", "/mcp", "/settings", "/devices"]) {
      expect(isHostedUnavailable(page)).toBe(false);
    }
  });
});
