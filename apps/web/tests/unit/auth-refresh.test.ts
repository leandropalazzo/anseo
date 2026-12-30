// @vitest-environment node
// Story 66.2, AC4: concurrent requests on one expired session spend its single-use
// refresh token once, in the proxy and in route handlers alike.

import { afterAll, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";

import { createRefreshCoalescer } from "@/lib/auth/refresh-coalescer";

import {
  cookieWrites,
  forwardedHeaders,
  passedThrough,
  request,
  serve,
  sessionCookie,
  setCookie,
  startHosted,
  type Hosted,
} from "../support/hosted";

vi.mock("next/headers", async () => (await import("../support/hosted")).nextHeaders);

let hosted: Hosted;
beforeAll(async () => {
  hosted = await startHosted();
});
afterAll(() => hosted.close());
beforeEach(() => {
  hosted.api.state.requests.length = 0;
  hosted.api.state.override = null;
  hosted.workos.state.failRefresh = false;
  hosted.workos.state.log.length = 0;
});

const grants = () => hosted.workos.state.log.filter((e) => e.path.endsWith("/authenticate")).length;

const run = async (incoming: ReturnType<typeof request>) =>
  (await import("@/proxy")).proxy(incoming);

describe("parallel requests with an expired token", () => {
  it("refresh once and none of them clears the session", async () => {
    const { sealed } = await sessionCookie(hosted, "alice", { ttl: -60 });
    const jar = new Map([["wos-session", sealed]]);
    const paths = ["/runs", "/api/projects", "/api/projects/select", "/api/serve/status", "/api/prompts"];
    const responses = await Promise.all(paths.map((path) => run(request(path, { cookies: jar }))));

    expect(grants()).toBe(1);
    for (const response of responses) {
      expect(passedThrough(response)).toBe(true);
      const cookie = setCookie(response, "wos-session") as string;
      expect(cookie).not.toContain("Max-Age=0");
      expect(cookie.split(";")[0]).not.toBe("wos-session=");
    }
  });

  it("serves a late request still holding the old cookie", async () => {
    const { sealed } = await sessionCookie(hosted, "alice", { ttl: -60 });
    const jar = new Map([["wos-session", sealed]]);
    await run(request("/runs", { cookies: jar }));
    const late = await run(request("/api/projects", { cookies: jar }));
    expect(passedThrough(late)).toBe(true);
    expect(grants()).toBe(1);
  });

  it("shares the refresh between the proxy and a route handler", async () => {
    const { sealed, accessToken } = await sessionCookie(hosted, "alice");
    const jar = new Map([["wos-session", sealed]]);
    const incoming = request("/api/projects", { cookies: jar });
    serve(forwardedHeaders(incoming, await run(incoming)));
    hosted.workos.state.log.length = 0;
    hosted.api.state.override = (call) =>
      call.headers.authorization === `Bearer ${accessToken}`
        ? { status: 401, body: { error: "auth_invalid" } }
        : null;

    // Both are refused the same token and both hold the same refresh token.
    const { apiFetch } = await import("@/lib/auth/upstream");
    const [handler, page] = await Promise.all([
      apiFetch("/v1/schedules"),
      run(request("/runs", { cookies: jar })),
    ]);

    expect(handler.status).toBe(200);
    expect(passedThrough(page)).toBe(true);
    expect(grants()).toBe(1);
    expect(cookieWrites().filter((w) => w.name === "wos-session" && !w.value)).toHaveLength(0);
  });

  it("still signs out every caller when the one refresh fails", async () => {
    hosted.workos.state.failRefresh = true;
    const { sealed } = await sessionCookie(hosted, "alice", { ttl: -60 });
    const jar = new Map([["wos-session", sealed]]);
    const responses = await Promise.all(
      ["/api/projects", "/api/prompts"].map((path) => run(request(path, { cookies: jar }))),
    );
    for (const response of responses) {
      expect(response.status).toBe(401);
      expect(setCookie(response, "wos-session")).toContain("Max-Age=0");
    }
  });
});

describe("the refresh cache", () => {
  const counting = () => {
    let calls = 0;
    const grant = vi.fn(async (options: { refreshToken: string; organizationId?: string }) => {
      calls += 1;
      return { refreshToken: `${options.refreshToken}>${calls}` };
    });
    return grant;
  };

  it("forgets a result after its window", async () => {
    let time = 0;
    const grant = counting();
    const refresh = createRefreshCoalescer(grant, { now: () => time, reuseMs: 100 });
    await refresh({ refreshToken: "a" });
    time = 99;
    await refresh({ refreshToken: "a" });
    expect(grant).toHaveBeenCalledTimes(1);
    time = 100;
    await refresh({ refreshToken: "a" });
    expect(grant).toHaveBeenCalledTimes(2);
  });

  it("stays within its limit", async () => {
    const refresh = createRefreshCoalescer(counting(), { limit: 3 });
    for (let i = 0; i < 10; i += 1) await refresh({ refreshToken: `t${i}` });
    expect(refresh.size()).toBe(3);
  });

  it("keeps organizations apart", async () => {
    const grant = counting();
    const refresh = createRefreshCoalescer(grant);
    await refresh({ refreshToken: "a", organizationId: "one" });
    await refresh({ refreshToken: "a", organizationId: "two" });
    expect(grant).toHaveBeenCalledTimes(2);
  });

  it("does not hand a caller a token that has since been spent", async () => {
    const refresh = createRefreshCoalescer(counting());
    const first = await refresh({ refreshToken: "a" });
    const second = await refresh({ refreshToken: first.refreshToken });
    expect(await refresh({ refreshToken: "a" })).toEqual(second);
  });

  it("does not remember a failure", async () => {
    const grant = vi
      .fn<(options: { refreshToken: string }) => Promise<{ refreshToken: string }>>()
      .mockRejectedValueOnce(new Error("network"))
      .mockResolvedValue({ refreshToken: "b" });
    const refresh = createRefreshCoalescer(grant);
    await expect(refresh({ refreshToken: "a" })).rejects.toThrow("network");
    expect(await refresh({ refreshToken: "a" })).toEqual({ refreshToken: "b" });
  });
});
