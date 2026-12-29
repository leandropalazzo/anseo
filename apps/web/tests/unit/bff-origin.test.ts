// @vitest-environment node
import { afterEach, describe, expect, it, vi } from "vitest";

import { proxy } from "@/lib/dashboards/bff";

vi.mock("@/lib/api", () => ({
  API_BASE_URL: "http://api.internal",
  setupHeaders: async () => ({}),
}));

afterEach(() => vi.unstubAllGlobals());

async function send(headers: Record<string, string>, method = "POST", url = "http://localhost:3000/api/dashboards") {
  const upstream = vi.fn(async () => new Response("{}", { status: 200 }));
  vi.stubGlobal("fetch", upstream);
  const request = new Request(url, { method, headers, body: method === "GET" ? undefined : "{}" });
  const response = await proxy(request, { segments: ["dashboards"] });
  return { request, response, upstream };
}

describe("same-origin check on proxied writes", () => {
  it.each<[string, Record<string, string>]>([
    ["a same-origin browser", { host: "app.example", origin: "http://app.example", "sec-fetch-site": "same-origin" }],
    ["TLS terminated in front", { host: "app.example", origin: "https://app.example" }],
    ["a default port spelled out", { host: "App.Example:443", origin: "https://app.example" }],
    ["a forwarded host", { host: "web:3000", "x-forwarded-host": "app.example, inner", origin: "https://app.example" }],
    ["no Host header", { origin: "http://localhost:3000" }],
    ["a non-browser client", {}],
  ])("allows %s", async (_, headers) => {
    const { response, upstream } = await send(headers);
    expect(response.status).toBe(200);
    expect(upstream).toHaveBeenCalledOnce();
  });

  it.each<[string, Record<string, string>]>([
    ["a cross-site fetch", { "sec-fetch-site": "cross-site" }],
    ["a same-site fetch", { "sec-fetch-site": "same-site" }],
    ["a user-initiated navigation", { "sec-fetch-site": "none" }],
    ["another host", { host: "app.example", origin: "https://attacker.example" }],
    ["another port", { host: "app.example:3000", origin: "http://app.example:4000" }],
    ["a null origin", { host: "app.example", origin: "null" }],
    ["a non-web scheme", { host: "app.example", origin: "file://app.example" }],
    ["an origin with a path", { host: "app.example", origin: "http://app.example/x" }],
  ])("rejects %s before reading the body or calling upstream", async (_, headers) => {
    for (const method of ["POST", "PUT", "PATCH", "DELETE"]) {
      const { request, response, upstream } = await send(headers, method);
      expect(response.status).toBe(403);
      expect(response.headers.get("Cache-Control")).toBe("no-store");
      expect((await response.json()).error).toBe("cross_origin_forbidden");
      expect(request.bodyUsed).toBe(false);
      expect(upstream).not.toHaveBeenCalled();
    }
  });

  it("leaves reads unaffected", async () => {
    const { response, upstream } = await send(
      { host: "app.example", origin: "https://attacker.example", "sec-fetch-site": "cross-site" },
      "GET",
    );
    expect(response.status).toBe(200);
    expect(upstream).toHaveBeenCalledOnce();
  });
});
