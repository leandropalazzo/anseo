// @vitest-environment node
// Story 66.2: the hosted request gate, against the real AuthKit SDK.

import { afterAll, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";

import { AUTH_ROUTES, isSharePath } from "@/lib/auth/paths";

import {
  forwardedHeaders,
  ORIGIN,
  parseCookies,
  passedThrough,
  request,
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
});

const run = async (incoming: ReturnType<typeof request>) =>
  (await import("@/proxy")).proxy(incoming);

const signedIn = async (user: string, extra: Record<string, string> = {}, options = {}) => {
  const { sealed, accessToken } = await sessionCookie(hosted, user, options);
  return { jar: new Map(Object.entries({ "wos-session": sealed, ...extra })), accessToken };
};

/** Every `page.tsx` as the URL path it serves. */
const PAGES = Object.keys(import.meta.glob("../../app/**/page.tsx")).map((file) => {
  const segments = file
    .replace("../../app", "")
    .replace(/\/page\.tsx$/, "")
    .split("/")
    // Route groups are not part of the URL; `%5F` is an escaped underscore.
    .filter((segment) => segment && !segment.startsWith("("))
    .map((segment) => segment.replace("%5F", "_").replace(/^\[.+\]$/, "sample"));
  return `/${segments.join("/")}`;
});

describe("signed out", () => {
  it("finds the application's pages", () => {
    expect(PAGES.length).toBeGreaterThan(20);
  });

  it.each(PAGES)("page %s is protected or explicitly public", async (page) => {
    const response = await run(request(page));
    if (AUTH_ROUTES.includes(page) || isSharePath(page)) {
      expect(passedThrough(response)).toBe(true);
      return;
    }
    expect(passedThrough(response)).toBe(false);
    expect(response.status).toBe(307);
    const location = new URL(response.headers.get("location") as string);
    expect(location.origin).toBe(hosted.workos.url);
    expect(location.pathname).toBe("/user_management/authorize");
    expect(hosted.api.state.requests).toHaveLength(0);
  });

  it.each(["/api/projects", "/api/dashboards", "/api/audit", "/report.csv.png"])(
    "%s is refused",
    async (path) => {
      const response = await run(request(path));
      if (path.startsWith("/api/")) {
        expect(response.status).toBe(401);
        expect(await response.json()).toMatchObject({ error: "unauthenticated" });
      } else {
        expect(passedThrough(response)).toBe(false);
      }
    },
  );

  it("never redirects a mutation to the sign-in page", async () => {
    const response = await run(request("/runs", { method: "POST" }));
    expect(response.status).toBe(401);
  });

  it.each(["/api/health", "/anseo-mark.svg", "/favicon.ico", "/shared/dashboards/t", "/api/shared/dashboards/t"])(
    "%s is public and never reads a session",
    async (path) => {
      const { jar } = await signedIn("alice", {}, { ttl: -60 });
      const before = hosted.workos.state.log.length;
      const response = await run(request(path, { cookies: jar }));
      expect(passedThrough(response)).toBe(true);
      expect(response.headers.getSetCookie()).toEqual([]);
      expect(hosted.workos.state.log).toHaveLength(before);
      expect(hosted.api.state.requests).toHaveLength(0);
    },
  );

  it("treats a tampered session cookie as signed out", async () => {
    const response = await run(request("/runs", { cookies: new Map([["wos-session", "Fe26.2*forged"]]) }));
    expect(response.status).toBe(307);
    expect(passedThrough(response)).toBe(false);
  });
});

describe("signed in", () => {
  it("lets the page through and selects the user's first project", async () => {
    const { jar, accessToken } = await signedIn("alice");
    const incoming = request("/runs", { cookies: jar });
    const response = await run(incoming);
    expect(passedThrough(response)).toBe(true);
    expect(hosted.api.state.requests[0]?.headers.authorization).toBe(`Bearer ${accessToken}`);
    expect(hosted.api.state.requests[0]?.headers["x-anseo-api-key"]).toBeUndefined();
    const cookie = setCookie(response, "anseo_project") as string;
    expect(cookie).toContain("anseo_project=alpha-brand");
    expect(cookie).toContain("HttpOnly");
    expect(cookie).toContain("SameSite=Lax");
    expect(parseCookies(forwardedHeaders(incoming, response).get("cookie")).get("anseo_project")).toBe(
      "alpha-brand",
    );
  });

  it("replaces another organization's project cookie", async () => {
    const { jar } = await signedIn("bob", { anseo_project: "alpha-brand" });
    const incoming = request("/runs", { cookies: jar });
    const response = await run(incoming);
    expect(setCookie(response, "anseo_project")).toContain("anseo_project=beta-brand");
    expect(forwardedHeaders(incoming, response).get("cookie")).not.toContain("alpha-brand");
  });

  it("clears the project cookie when the role cannot list projects", async () => {
    const { jar } = await signedIn("alice", { anseo_project: "alpha-brand" });
    hosted.api.state.override = () => ({ status: 403, body: { error: "auth_forbidden" } });
    const incoming = request("/runs", { cookies: jar });
    const response = await run(incoming);
    expect(passedThrough(response)).toBe(true);
    expect(setCookie(response, "anseo_project")).toContain("Max-Age=0");
    expect(forwardedHeaders(incoming, response).get("cookie")).not.toContain("alpha-brand");
  });

  it("leaves the project cookie alone during an API outage", async () => {
    const { jar } = await signedIn("alice", { anseo_project: "alpha-second" });
    hosted.api.state.override = () => ({ status: 500 });
    const response = await run(request("/runs", { cookies: jar }));
    expect(passedThrough(response)).toBe(true);
    expect(setCookie(response, "anseo_project")).toBeUndefined();
  });

  it("asks a multi-organization user to choose, keeping the return path", async () => {
    const { jar } = await signedIn("multi", {}, { withoutOrganization: true });
    const response = await run(request("/runs?x=1", { cookies: jar }));
    const location = new URL(response.headers.get("location") as string);
    expect(location.pathname).toBe("/select-organization");
    expect(location.searchParams.get("returnTo")).toBe("/runs?x=1");
    const chooser = await run(request("/select-organization", { cookies: jar }));
    expect(passedThrough(chooser)).toBe(true);
    // The choice itself must reach its handler, not bounce back to the chooser.
    hosted.api.state.requests.length = 0;
    const choice = await run(
      request("/select-organization/choose", { method: "POST", cookies: jar }),
    );
    expect(passedThrough(choice)).toBe(true);
    expect(hosted.api.state.requests).toHaveLength(0);
  });

  it("sends an identity the API does not know to /no-workspace without looping", async () => {
    const { jar } = await signedIn("stranger");
    const response = await run(request("/runs", { cookies: jar }));
    expect(new URL(response.headers.get("location") as string).pathname).toBe("/no-workspace");
    // Renewing the token cannot help, so it is not tried and the session stays.
    expect(hosted.api.state.requests).toHaveLength(1);
    expect(setCookie(response, "wos-session")).toBeUndefined();

    hosted.api.state.requests.length = 0;
    const landing = await run(request("/no-workspace", { cookies: jar }));
    expect(passedThrough(landing)).toBe(true);
    expect(hosted.api.state.requests).toHaveLength(0);
  });
});

describe("session refresh", () => {
  it("refreshes an expired token and forwards the new session to the render", async () => {
    const { jar } = await signedIn("alice", {}, { ttl: -60 });
    const incoming = request("/runs", { cookies: jar });
    const response = await run(incoming);
    expect(passedThrough(response)).toBe(true);
    const issued = (setCookie(response, "wos-session") as string).split(";")[0].slice("wos-session=".length);
    expect(issued).not.toBe(jar.get("wos-session"));
    expect(parseCookies(forwardedHeaders(incoming, response).get("cookie")).get("wos-session")).toBe(issued);
  });

  it("forces one refresh when the API refuses a token that looked valid", async () => {
    const { jar, accessToken } = await signedIn("alice");
    hosted.api.state.override = (record) =>
      record.headers.authorization === `Bearer ${accessToken}`
        ? { status: 401, body: { error: "auth_invalid" } }
        : null;
    const response = await run(request("/runs", { cookies: jar }));
    expect(passedThrough(response)).toBe(true);
    expect(hosted.api.state.requests).toHaveLength(2);
    expect(setCookie(response, "wos-session")).toBeDefined();
  });

  it("clears the session and returns to sign-in when refresh fails", async () => {
    hosted.workos.state.failRefresh = true;
    const { jar } = await signedIn("alice", { anseo_project: "alpha-brand" }, { ttl: -60 });
    const response = await run(request("/runs", { cookies: jar }));
    expect(passedThrough(response)).toBe(false);
    expect(setCookie(response, "wos-session")).toContain("Max-Age=0");
    expect(setCookie(response, "anseo_project")).toContain("Max-Age=0");
  });

  it("clears the session when a forced refresh fails", async () => {
    hosted.workos.state.failRefresh = true;
    const { jar } = await signedIn("alice");
    hosted.api.state.override = () => ({ status: 401, body: { error: "auth_invalid" } });
    const response = await run(request("/runs?a=b", { cookies: jar }));
    const location = new URL(response.headers.get("location") as string);
    expect(location.pathname).toBe("/login");
    expect(location.searchParams.get("returnTo")).toBe("/runs?a=b");
    expect(setCookie(response, "wos-session")).toContain("Max-Age=0");
  });

  it("answers an API request with 401 and clears the dead session", async () => {
    hosted.workos.state.failRefresh = true;
    const { jar } = await signedIn("alice", {}, { ttl: -60 });
    const response = await run(request("/api/projects", { cookies: jar }));
    expect(response.status).toBe(401);
    expect(setCookie(response, "wos-session")).toContain("Max-Age=0");
  });
});

describe("a session the API keeps refusing", () => {
  const refuse = () => ({ status: 401, body: { error: "auth_invalid" } });

  it("is cleared after one retry and stops on a sign-in page", async () => {
    const { jar } = await signedIn("alice", { anseo_project: "alpha-brand" });
    hosted.api.state.override = refuse;
    const response = await run(request("/runs?a=b", { cookies: jar }));
    const location = new URL(response.headers.get("location") as string);
    expect(location.origin).toBe(ORIGIN);
    expect(location.pathname).toBe("/sign-in-again");
    expect(location.searchParams.get("returnTo")).toBe("/runs?a=b");
    expect(setCookie(response, "wos-session")).toContain("Max-Age=0");
    expect(setCookie(response, "anseo_project")).toContain("Max-Age=0");
    expect(hosted.api.state.requests).toHaveLength(2);

    // With the cleared cookie the landing page neither redirects nor calls.
    hosted.api.state.requests.length = 0;
    const landing = await run(request(`${location.pathname}${location.search}`));
    expect(passedThrough(landing)).toBe(true);
    expect(hosted.api.state.requests).toHaveLength(0);
  });
});

describe("redirect targets", () => {
  it("come from the configured origin, never from request headers", async () => {
    const { jar } = await signedIn("stranger");
    const response = await run(
      request("/runs", {
        cookies: jar,
        headers: { host: "evil.example", "x-forwarded-host": "evil.example" },
      }),
    );
    expect(new URL(response.headers.get("location") as string).origin).toBe(ORIGIN);
  });
});

describe("misconfiguration", () => {
  it("serves nothing", async () => {
    vi.stubEnv("ANSEO_WEB_AUTH_MODE", "bogus");
    const response = await run(request("/runs"));
    vi.stubEnv("ANSEO_WEB_AUTH_MODE", "workos");
    expect(response.status).toBe(500);
  });
});
