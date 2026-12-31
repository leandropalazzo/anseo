// @vitest-environment node
// Story 66.2, AC9: the proxy covers API routes, where Next.js silently truncates
// bodies past its configured limit.

import { readFileSync } from "node:fs";

import { afterEach, describe, expect, it, vi } from "vitest";

import { bodyLimit, refuseIncompleteBody } from "@/lib/auth/body-limit";

import { ORIGIN, passedThrough, request } from "../support/hosted";

const MB = 1024 * 1024;

afterEach(() => {
  vi.unstubAllEnvs();
  vi.resetModules();
});

const configured = async (mode: string) => {
  vi.stubEnv("ANSEO_WEB_AUTH_MODE", mode);
  vi.resetModules();
  const { default: config } = await import("@/next.config");
  return config.experimental?.proxyClientMaxBodySize;
};

describe("the configured limit", () => {
  it("is far above the 10 MB default for self-host", async () => {
    expect(await configured("")).toBe(1024 * MB);
  });

  it("stays small for hosted", async () => {
    expect(await configured("workos")).toBe(10 * MB);
  });

  it.each(["workos ", "workos\r", " workos\r\n"])(
    "stays small for hosted when the value is padded (%j)",
    async (mode) => {
      expect(await configured(mode)).toBe(10 * MB);
    },
  );

  it("ships with the runtime image, which `next start` reads it from", () => {
    const dockerfile = readFileSync("Dockerfile", "utf8");
    for (const file of ["next.config.ts", "lib/auth/body-limit.ts"]) {
      expect(dockerfile).toContain(`/app/${file} ./${file}`);
    }
  });
});

const post = (headers: Record<string, string>) =>
  new Request(`${ORIGIN}/api/prompts`, { method: "POST", headers });

describe("a body that would be cut off", () => {
  it.each([true, false])("is refused with 413 (hosted=%j)", (hosted) => {
    const length = String(bodyLimit(hosted) + 1);
    expect(refuseIncompleteBody(post({ "content-length": length }), hosted)?.status).toBe(413);
    expect(refuseIncompleteBody(post({ "content-length": String(bodyLimit(hosted)) }), hosted)).toBeNull();
  });

  it("is refused with 411 when hosted cannot know its size", () => {
    const chunked = post({ "transfer-encoding": "chunked" });
    expect(refuseIncompleteBody(chunked, true)?.status).toBe(411);
    expect(refuseIncompleteBody(chunked, false)).toBeNull();
  });

  it("never reaches the hosted gate", async () => {
    vi.stubEnv("ANSEO_WEB_AUTH_MODE", "workos");
    const { proxy } = await import("@/proxy");
    const response = await proxy(
      request("/api/prompts", { method: "POST", headers: { "content-length": String(11 * MB) } }),
    );
    expect(response.status).toBe(413);
    expect(await response.json()).toMatchObject({ error: "payload_too_large" });
  });

  it("lets a large self-host upload through", async () => {
    vi.stubEnv("ANSEO_WEB_AUTH_MODE", "");
    const { proxy } = await import("@/proxy");
    const response = await proxy(
      request("/api/crawlers/ingest", { method: "POST", headers: { "content-length": String(50 * MB) } }),
    );
    expect(passedThrough(response)).toBe(true);
  });
});
