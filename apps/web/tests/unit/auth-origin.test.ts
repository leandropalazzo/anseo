// @vitest-environment node
// Story 66.2, AC6: every mutating route handler refuses another origin before it
// reads the session, the body or the API. New routes are picked up by the glob.

import { afterAll, beforeAll, describe, expect, it, vi } from "vitest";

import { isSameOrigin } from "@/lib/auth/same-origin";

import {
  cookieWrites,
  forwardedHeaders,
  ORIGIN,
  request,
  sameOrigin,
  serve,
  sessionCookie,
  startHosted,
  type Hosted,
} from "../support/hosted";

vi.mock("next/headers", async () => (await import("../support/hosted")).nextHeaders);

let hosted: Hosted;
beforeAll(async () => {
  hosted = await startHosted();
});
afterAll(() => hosted.close());

const MODULES = import.meta.glob<Record<string, unknown>>("../../app/**/route.ts", { eager: true });
const MUTATING = ["POST", "PUT", "PATCH", "DELETE"];

const HANDLERS = Object.entries(MODULES).flatMap(([file, module]) =>
  MUTATING.filter((method) => typeof module[method] === "function").map((method) => ({
    name: `${method} ${file.replace("../../app", "").replace("/route.ts", "")}`,
    method,
    handler: module[method] as (request: Request, context: unknown) => Promise<Response>,
  })),
);

const context = {
  params: Promise.resolve({
    id: "i",
    widgetId: "w",
    linkId: "l",
    recipeId: "r",
    provider: "openai",
    name: "n",
    token: "t",
    slug: "s",
  }),
};

/** Posted to by an HTML form, not by script. */
const FORM_HANDLERS = new Set(["POST /select-organization/choose"]);

const CROSS_ORIGIN: Array<[string, Record<string, string>]> = [
  ["a foreign Origin", { origin: "https://evil.example" }],
  ["an opaque Origin", { origin: "null" }],
  ["a cross-site fetch", { "sec-fetch-site": "cross-site" }],
  ["a same-site subdomain", { "sec-fetch-site": "same-site" }],
  ["no proof at all", {}],
];

describe.each(CROSS_ORIGIN)("a mutation with %s", (_, headers) => {
  it.each(HANDLERS)("$name is refused", async ({ method, handler }) => {
    hosted.api.state.requests.length = 0;
    serve(new Headers());
    const response = await handler(
      request("/api/x", { method, headers: { "content-type": "application/json", ...headers }, body: "{}" }),
      context,
    );
    // The origin check comes first, even on routes hosted mode does not offer.
    expect(response.status).toBe(403);
    expect(hosted.api.state.requests).toHaveLength(0);
    expect(cookieWrites()).toHaveLength(0);
  });
});

describe("a mutation from this origin", () => {
  it.each(HANDLERS)("$name is not refused", async ({ name, method, handler }) => {
    const { sealed } = await sessionCookie(hosted, "alice");
    const incoming = request("/api/x", { cookies: new Map([["wos-session", sealed]]) });
    const { proxy } = await import("@/proxy");
    serve(forwardedHeaders(incoming, await proxy(incoming)));
    const log = vi.spyOn(console, "error").mockImplementation(() => {});
    // A handler may reject the empty body; it must not reject the origin, and
    // it must answer: a crash would prove nothing about the origin.
    const form = FORM_HANDLERS.has(name);
    const response = await handler(
      request("/api/x", {
        method,
        headers: {
          "content-type": form ? "application/x-www-form-urlencoded" : "application/json",
          ...sameOrigin,
        },
        body: form ? "organizationId=org_test_a&returnTo=%2F" : "{}",
      }),
      context,
    ).finally(() => log.mockRestore());
    expect(response).toBeInstanceOf(Response);
    if (name === "POST /api/workspaces") {
      // Provisioning defaults to off when unset; verify it passed origin check and hit provisioning_disabled.
      expect(response.status).toBe(403);
      expect(await response.json()).toMatchObject({ error: "provisioning_disabled" });
    } else {
      expect(response.status).not.toBe(403);
    }
  });
});

describe("coverage", () => {
  it("found the mutating handlers", () => {
    expect(HANDLERS.length).toBeGreaterThan(25);
  });
});

describe("the configured public origin", () => {
  const from = (headers: Record<string, string>, url = "http://10.0.0.1/api/x") =>
    new Request(url, { method: "POST", headers });

  it("is accepted whatever the internal host looks like", () => {
    expect(isSameOrigin(from({ host: "10.0.0.1", origin: ORIGIN }), true)).toBe(true);
  });

  it.each([
    ["a spoofed X-Forwarded-Host", { "x-forwarded-host": "evil.example", origin: "https://evil.example" }],
    ["a spoofed Host", { host: "evil.example", origin: "https://evil.example" }],
    ["both spoofed", { host: "evil.example", "x-forwarded-host": "evil.example", origin: "http://evil.example" }],
    ["a protocol-relative Origin", { origin: "//127.0.0.1:3999" }],
    ["a backslash", { origin: "http:\\\\127.0.0.1:3999" }],
    ["encoded slashes", { origin: "http:%2F%2F127.0.0.1:3999" }],
    ["an absolute URL with a path", { origin: `${ORIGIN}/runs` }],
    ["another scheme", { origin: "https://127.0.0.1:3999" }],
    ["another port", { origin: "http://127.0.0.1:4000" }],
    ["userinfo", { origin: "http://evil.example@127.0.0.1:3999" }],
  ])("refuses %s", (_, headers) => {
    expect(isSameOrigin(from(headers as Record<string, string>), true)).toBe(false);
  });

  it("fails closed when it is not configured", () => {
    vi.stubEnv("NEXT_PUBLIC_WORKOS_REDIRECT_URI", "");
    const request = from({ host: "127.0.0.1:3999", origin: ORIGIN, "sec-fetch-site": "same-origin" });
    expect(isSameOrigin(request, true)).toBe(false);
    vi.stubEnv("NEXT_PUBLIC_WORKOS_REDIRECT_URI", `${ORIGIN}/callback`);
  });

  it("leaves self-host matching the request's own host", () => {
    const forwarded = from({ "x-forwarded-host": "app.example.test", origin: "https://app.example.test" });
    expect(isSameOrigin(forwarded, false)).toBe(true);
    expect(isSameOrigin(from({}), false)).toBe(true);
  });
});
