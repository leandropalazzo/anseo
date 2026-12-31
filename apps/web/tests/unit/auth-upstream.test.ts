// @vitest-environment node
// Story 66.2: what the route handlers send to the API, the single retry, and
// that nothing is shared between users.

import { afterAll, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";

import {
  cookieWrites,
  forwardedHeaders,
  request,
  sameOrigin,
  serve,
  sessionCookie,
  startHosted,
  stubSelfHost,
  type Hosted,
  type Jar,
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
});

/** The headers a handler sees once the proxy has run for this user. */
async function headersFor(user: string, extra: Record<string, string> = {}) {
  const { sealed, accessToken } = await sessionCookie(hosted, user);
  const jar: Jar = new Map(Object.entries({ "wos-session": sealed, ...extra }));
  const incoming = request("/api/projects", { cookies: jar });
  const { proxy } = await import("@/proxy");
  const headers = forwardedHeaders(incoming, await proxy(incoming));
  return { headers, accessToken };
}

const apiCalls = () => hosted.api.state.requests;
const rejectAll = () => ({ status: 401, body: { error: "auth_invalid" } });

describe("credentials", () => {
  it("sends the user's token and never a key or a browser-supplied identity", async () => {
    const { headers, accessToken } = await headersFor("alice", { anseo_project: "alpha-second" });
    serve(headers);
    const { apiFetch } = await import("@/lib/auth/upstream");
    const response = await apiFetch("/v1/schedules");
    expect(response.status).toBe(200);
    const sent = apiCalls().at(-1)?.headers ?? {};
    expect(sent.authorization).toBe(`Bearer ${accessToken}`);
    expect(sent["x-anseo-project"]).toBe("alpha-second");
    for (const call of apiCalls()) {
      expect(call.headers["x-anseo-api-key"]).toBeUndefined();
      expect(JSON.stringify(call.headers)).not.toContain(hosted.env.ANSEO_API_KEY);
    }
  });

  it("drops identity headers the browser sends to a route", async () => {
    const { headers } = await headersFor("bob");
    serve(headers);
    const { GET } = await import("@/app/api/schedules/route");
    await (GET as (r: Request) => Promise<Response>)(
      request("/api/schedules", {
        headers: {
          authorization: "Bearer forged",
          "x-anseo-api-key": "forged",
          "x-anseo-project": "alpha-brand",
        },
      }),
    );
    for (const call of apiCalls()) {
      expect(JSON.stringify(call.headers)).not.toContain("forged");
      expect(call.headers["x-anseo-project"] ?? "beta-brand").toBe("beta-brand");
    }
  });

  it("answers 401 without calling the API when there is no session", async () => {
    serve(forwardedHeaders(request("/x"), new Response()));
    const { proxy } = await import("@/proxy");
    const incoming = request("/login");
    serve(forwardedHeaders(incoming, await proxy(incoming)));
    const { apiFetch } = await import("@/lib/auth/upstream");
    expect((await apiFetch("/v1/projects")).status).toBe(401);
    expect(apiCalls()).toHaveLength(0);
  });
});

describe("refresh and retry", () => {
  it("refreshes once and retries once after auth_invalid", async () => {
    const { headers, accessToken } = await headersFor("alice");
    serve(headers);
    hosted.api.state.override = (call) =>
      call.headers.authorization === `Bearer ${accessToken}` ? rejectAll() : null;
    hosted.workos.state.log.length = 0;
    const { apiFetch } = await import("@/lib/auth/upstream");
    const response = await apiFetch("/v1/projects", { method: "POST", json: true, body: "{}" });
    expect(response.status).toBe(200);
    expect(apiCalls().filter((c) => c.method === "POST")).toHaveLength(2);
    expect(hosted.workos.state.log.filter((e) => e.path.endsWith("/authenticate"))).toHaveLength(1);
  });

  it("does not retry an identity the API does not know", async () => {
    const { headers } = await headersFor("alice");
    serve(headers);
    hosted.api.state.override = () => ({ status: 401, body: { error: "identity_unmapped" } });
    const { apiFetch } = await import("@/lib/auth/upstream");
    const response = await apiFetch("/v1/projects");
    expect(await response.json()).toMatchObject({ error: "no_workspace" });
    expect(apiCalls()).toHaveLength(1);
    expect(cookieWrites()).toHaveLength(0);
  });

  it("stops after one retry and clears the session when the fresh token is refused too", async () => {
    const { headers } = await headersFor("alice");
    serve(headers);
    hosted.api.state.override = rejectAll;
    const { apiFetch } = await import("@/lib/auth/upstream");
    const response = await apiFetch("/v1/projects");
    expect(response.status).toBe(401);
    expect(await response.json()).toMatchObject({ error: "unauthenticated" });
    expect(apiCalls()).toHaveLength(2);
    expect(cookieWrites().findLast((w) => w.name === "wos-session")?.value).toBe("");
  });

  it("clears the session when refresh fails", async () => {
    const { headers } = await headersFor("alice");
    serve(headers);
    hosted.api.state.override = rejectAll;
    hosted.workos.state.failRefresh = true;
    const { apiFetch } = await import("@/lib/auth/upstream");
    const response = await apiFetch("/v1/projects");
    expect(response.status).toBe(401);
    expect(cookieWrites().find((w) => w.name === "wos-session")?.value).toBe("");
    expect(cookieWrites().some((w) => w.name === "anseo_project")).toBe(true);
    expect(apiCalls()).toHaveLength(1);
  });

  it.each([400, 401, 403, 409, 429, 500, 503])("never repeats a mutation after %i", async (status) => {
    const { headers } = await headersFor("alice");
    serve(headers);
    hosted.api.state.override = () => ({ status, body: { error: "something_else" } });
    const { apiFetch } = await import("@/lib/auth/upstream");
    const response = await apiFetch("/v1/projects", { method: "POST", json: true, body: "{}" });
    expect(response.status).toBe(status);
    expect(apiCalls()).toHaveLength(1);
  });
});

describe("a session the proxy has just refreshed", () => {
  it("survives the API refusing that token once", async () => {
    const { sealed } = await sessionCookie(hosted, "alice", { ttl: -60 });
    const incoming = request("/api/projects", { cookies: new Map([["wos-session", sealed]]) });
    const { proxy } = await import("@/proxy");
    const forwarded = forwardedHeaders(incoming, await proxy(incoming));
    expect(forwarded.get("cookie")).not.toContain(sealed);
    serve(forwarded);
    hosted.api.state.override = () => (apiCalls().length === 1 ? rejectAll() : null);
    const { apiFetch } = await import("@/lib/auth/upstream");
    const response = await apiFetch("/v1/projects");
    expect(response.status).toBe(200);
    expect(apiCalls()).toHaveLength(2);
    expect(cookieWrites().filter((w) => w.name === "wos-session" && !w.value)).toHaveLength(0);
  });
});

describe("renaming the selected project", () => {
  const rename = async (name: string, status = 200) => {
    const { headers } = await headersFor("alice", { anseo_project: "alpha-second" });
    const cookie = headers.get("cookie") as string;
    serve(headers);
    hosted.api.state.override = (call) =>
      call.path === "/v1/setup/brand" ? { status, body: { name } } : null;
    const { PUT } = await import("@/app/api/setup/brand/route");
    return PUT(
      request("/api/setup/brand", {
        method: "PUT",
        headers: { "content-type": "application/json", cookie, ...sameOrigin },
        body: JSON.stringify({ name }),
      }),
    );
  };

  it("keeps it selected under its new name", async () => {
    const response = await rename("renamed");
    expect(response.headers.getSetCookie().join()).toContain("anseo_project=renamed");
    expect(response.headers.getSetCookie().join()).not.toMatch(/; Secure/i);
  });

  it.each([
    ["an unchanged name", "alpha-second", 200],
    ["a refused rename", "renamed", 409],
  ])("leaves the cookie alone after %s", async (_, name, status) => {
    expect((await rename(name, status)).headers.getSetCookie()).toEqual([]);
  });
});

describe("organization selection required", () => {
  it.each([
    ["the project selector", async () => (await import("@/app/api/projects/select/route")).GET(request("/api/projects/select"))],
    [
      "the notification count",
      async () =>
        (await import("@/app/api/analytics/anomalies/route")).GET(
          request("/api/analytics/anomalies"),
        ),
    ],
  ])("reaches the browser from %s", async (_, call) => {
    const { sealed } = await sessionCookie(hosted, "multi", { withoutOrganization: true });
    const jar: Jar = new Map([
      ["wos-session", sealed],
      ["anseo_project", "alpha-brand"],
    ]);
    const incoming = request("/api/projects", { cookies: jar });
    const { proxy } = await import("@/proxy");
    serve(forwardedHeaders(incoming, await proxy(incoming)));
    const response = await call();
    expect(response.status).toBe(409);
    expect(await response.json()).toMatchObject({ error: "organization_selection_required" });
  });
});

describe("a server render without a session", () => {
  it("redirects even from a page that catches its read errors", async () => {
    const incoming = request("/login");
    const { proxy } = await import("@/proxy");
    serve(forwardedHeaders(incoming, await proxy(incoming)));
    const { default: RunsPage } = await import("@/app/runs/page");
    await expect(RunsPage()).rejects.toMatchObject({
      digest: expect.stringContaining("NEXT_REDIRECT"),
    });
  });
});

describe("isolation between users and projects", () => {
  const listed = async (user: string, cookie?: string) => {
    const { headers } = await headersFor(user, cookie ? { anseo_project: cookie } : {});
    serve(headers);
    const { GET } = await import("@/app/api/projects/route");
    const response = await (GET as () => Promise<Response>)();
    return JSON.stringify(await response.json());
  };

  it("serves each user their own data, one after the other", async () => {
    const first = await listed("alice");
    const second = await listed("bob", "alpha-brand");
    const third = await listed("alice", "beta-brand");
    expect(first).toContain("alpha-brand");
    expect(second).toContain("beta-brand");
    expect(second).not.toContain("alpha");
    expect(third).not.toContain("beta");
  });

  it("keeps interleaved server renders apart", async () => {
    const { hostedGetJson } = await import("@/lib/auth/upstream");
    const results: string[] = [];
    for (const user of ["alice", "bob", "alice", "bob"]) {
      serve((await headersFor(user)).headers);
      results.push(JSON.stringify(await hostedGetJson("/v1/runs")));
    }
    expect(results[0]).toContain("org_test_a");
    expect(results[1]).toContain("org_test_b");
    expect(results[1]).toContain("beta-brand");
    expect(results[2]).not.toContain("beta");
    expect(results[3]).not.toContain("alpha");
  });

  it("refuses to store a project the user cannot see", async () => {
    serve((await headersFor("bob")).headers);
    const { POST } = await import("@/app/api/projects/select/route");
    const select = (name: string) =>
      POST(
        request("/api/projects/select", {
          method: "POST",
          headers: { "content-type": "application/json", ...sameOrigin },
          body: JSON.stringify({ name }),
        }),
      );
    const foreign = await select("alpha-brand");
    expect(foreign.status).toBe(404);
    expect(foreign.headers.getSetCookie()).toEqual([]);
    const own = await select("beta-brand");
    expect(own.headers.getSetCookie().join()).toContain("anseo_project=beta-brand");
  });

  it("does not report another organization's project cookie", async () => {
    const { headers } = await headersFor("bob");
    // As if the cookie reached the handler without passing the proxy.
    headers.set("cookie", `${headers.get("cookie")?.replace(/anseo_project=[^;]*(; )?/, "")}; anseo_project=alpha-brand`);
    serve(headers);
    const { GET } = await import("@/app/api/projects/select/route");
    expect(await (await GET(request("/api/projects/select"))).json()).toEqual({ name: null });
  });
});

describe("public share links", () => {
  const share = async () => {
    const { headers } = await headersFor("alice", { anseo_project: "alpha-brand" });
    serve(headers);
    hosted.api.state.requests.length = 0;
    const { GET } = await import("@/app/api/shared/dashboards/[token]/route");
    return GET(
      request("/api/shared/dashboards/tok", { headers: { cookie: headers.get("cookie") as string } }),
      { params: Promise.resolve({ token: "tok" }) },
    );
  };

  it("sends no session, key or project, even when signed in", async () => {
    const response = await share();
    expect(apiCalls()).toHaveLength(1);
    const sent = apiCalls()[0].headers;
    for (const name of ["authorization", "cookie", "x-anseo-api-key", "x-anseo-project"]) {
      expect(sent[name]).toBeUndefined();
    }
    expect(response.headers.get("cache-control")).toContain("no-store");
    expect(response.headers.get("x-robots-tag")).toContain("noindex");
    expect(response.headers.get("referrer-policy")).toBe("no-referrer");
    expect(cookieWrites()).toHaveLength(0);
  });

  it("keeps a 429 and its Retry-After", async () => {
    hosted.api.state.override = (call) =>
      call.path.startsWith("/v1/shared/")
        ? { status: 429, body: { error: "rate_limited" }, headers: { "Retry-After": "17" } }
        : null;
    const response = await share();
    expect(response.status).toBe(429);
    expect(response.headers.get("retry-after")).toBe("17");
  });
});

describe("self-host", () => {
  it("still sends the shared key and nothing from WorkOS", async () => {
    const restore = stubSelfHost(hosted);
    serve(new Headers({ cookie: "anseo_project=alpha-brand" }));
    hosted.api.state.override = (call) =>
      call.path === "/v1/projects" ? { status: 200, body: { projects: [{ name: "alpha-brand" }] } } : null;
    const { apiFetch } = await import("@/lib/auth/upstream");
    await apiFetch("/v1/schedules");
    restore();
    const sent = apiCalls().at(-1)?.headers ?? {};
    expect(sent["x-anseo-api-key"]).toBe(hosted.env.ANSEO_API_KEY);
    expect(sent["x-anseo-project"]).toBe("alpha-brand");
    expect(sent.authorization).toBeUndefined();
  });
});
