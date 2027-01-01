// Every place the hosted dashboard expires a cookie, checked against the
// attributes the cookie is set with (Story 66.7 follow-up). Run once for an
// https deployment, where `Secure` is required, and once for a local http
// origin, where the set path leaves it off and the clear path must match.
//
// The calling test file must mock `next/headers` with `nextHeaders`.

import { afterAll, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";

import {
  cookieWrites,
  forwardedHeaders,
  request,
  serve,
  sessionCookie,
  setCookie,
  startHosted,
  type Hosted,
  type Jar,
} from "./hosted";

interface Attributes {
  value: string;
  maxAge: number | undefined;
  path: string | undefined;
  httpOnly: boolean;
  sameSite: string | undefined;
  secure: boolean;
}

/** A `Set-Cookie` line, read attribute by attribute. */
function parseLine(line: string): Attributes {
  const [pair, ...rest] = line.split(";").map((part) => part.trim());
  const attributes = new Map(
    rest.map((part) => {
      const at = part.indexOf("=");
      return at < 0 ? [part.toLowerCase(), ""] : [part.slice(0, at).toLowerCase(), part.slice(at + 1)];
    }),
  );
  return {
    value: pair.slice(pair.indexOf("=") + 1),
    maxAge: attributes.has("max-age") ? Number(attributes.get("max-age")) : undefined,
    path: attributes.get("path"),
    httpOnly: attributes.has("httponly"),
    sameSite: attributes.get("samesite")?.toLowerCase(),
    secure: attributes.has("secure"),
  };
}

/** The last write of a cookie through `cookies()`. */
function written(name: string): Attributes | undefined {
  const write = cookieWrites().findLast((w) => w.name === name);
  if (!write) return undefined;
  const options = (write.options ?? {}) as Record<string, unknown>;
  return {
    value: write.value,
    maxAge: options.maxAge as number | undefined,
    path: options.path as string | undefined,
    httpOnly: options.httpOnly === true,
    sameSite: typeof options.sameSite === "string" ? options.sameSite.toLowerCase() : undefined,
    secure: options.secure === true,
  };
}

export function describeCookieClears(label: string, origin: string, secure: boolean): void {
  const cleared: Attributes = { value: "", maxAge: 0, path: "/", httpOnly: true, sameSite: "lax", secure };
  const fromHere = { origin, "sec-fetch-site": "same-origin" };

  describe(`expiring a cookie on ${label}`, () => {
    let hosted: Hosted;
    beforeAll(async () => {
      hosted = await startHosted();
      // Before anything imports AuthKit, which reads it at module load.
      vi.stubEnv("NEXT_PUBLIC_WORKOS_REDIRECT_URI", `${origin}/callback`);
    });
    afterAll(() => hosted.close());
    beforeEach(() => {
      hosted.api.state.override = null;
      hosted.workos.state.failRefresh = false;
      serve(new Headers());
    });

    const run = async (incoming: ReturnType<typeof request>) => (await import("@/proxy")).proxy(incoming);
    const line = (response: Response, name: string) => parseLine(setCookie(response, name) ?? "missing=1");

    /** Make the next handler see this user's session, as the proxy leaves it. */
    async function signIn(user: string, extra: Record<string, string> = {}, options = {}) {
      const { sealed } = await sessionCookie(hosted, user, options);
      const jar: Jar = new Map(Object.entries({ "wos-session": sealed, ...extra }));
      const incoming = request("/api/projects", { cookies: jar });
      const headers = forwardedHeaders(incoming, await run(incoming));
      serve(headers);
      return headers;
    }

    it("the proxy expires the session and the project when the session cannot be refreshed", async () => {
      hosted.workos.state.failRefresh = true;
      const dead = await sessionCookie(hosted, "alice", { ttl: -60 });
      const response = await run(request("/runs", { cookies: new Map([["wos-session", dead.sealed]]) }));
      expect(line(response, "wos-session")).toEqual(cleared);
      expect(line(response, "anseo_project")).toEqual(cleared);
    });

    it("the proxy expires a project the user can no longer list", async () => {
      const { sealed } = await sessionCookie(hosted, "alice");
      hosted.api.state.override = (made) =>
        made.path === "/v1/projects" ? { status: 403, body: { error: "auth_forbidden" } } : null;
      const response = await run(
        request("/runs", { cookies: new Map([["wos-session", sealed], ["anseo_project", "alpha-brand"]]) }),
      );
      expect(line(response, "anseo_project")).toEqual(cleared);
    });

    it("a route handler expires both when a freshly issued token is refused", async () => {
      await signIn("alice", { anseo_project: "alpha-brand" });
      hosted.api.state.override = () => ({ status: 401, body: { error: "auth_invalid" } });
      const { apiFetch } = await import("@/lib/auth/upstream");
      expect((await apiFetch("/v1/projects")).status).toBe(401);
      expect(written("wos-session")).toEqual(cleared);
      expect(written("anseo_project")).toEqual(cleared);
    });

    it("a route handler expires both when the refresh fails", async () => {
      await signIn("alice", { anseo_project: "alpha-brand" });
      hosted.api.state.override = () => ({ status: 401, body: { error: "auth_invalid" } });
      hosted.workos.state.failRefresh = true;
      const { apiFetch } = await import("@/lib/auth/upstream");
      expect((await apiFetch("/v1/projects")).status).toBe(401);
      expect(written("wos-session")).toEqual(cleared);
      expect(written("anseo_project")).toEqual(cleared);
    });

    it("a change aimed at a project that is gone expires the project", async () => {
      const headers = await signIn("alice");
      // As when the cookie reaches a handler: the proxy does not rewrite it on API routes.
      headers.set("cookie", `${headers.get("cookie")}; anseo_project=beta-brand`);
      serve(headers);
      const { apiFetch } = await import("@/lib/auth/upstream");
      const response = await apiFetch("/v1/schedules", { method: "POST", json: true, body: "{}" });
      expect(response.status).toBe(409);
      expect(written("anseo_project")).toEqual(cleared);
    });

    it("reading the selection expires a project of another organization", async () => {
      const headers = await signIn("bob");
      headers.set("cookie", `${headers.get("cookie")}; anseo_project=alpha-brand`);
      serve(headers);
      const { GET } = await import("@/app/api/projects/select/route");
      const response = await GET(request("/api/projects/select"));
      expect(await response.json()).toEqual({ name: null });
      expect(line(response, "anseo_project")).toEqual(cleared);
    });

    it("signing out expires the project, and AuthKit expires the session the same way", async () => {
      await signIn("alice");
      const { POST } = await import("@/app/logout/route");
      const response = await POST(request("/logout", { method: "POST", headers: fromHere }));
      expect(response.status).toBe(303);
      expect(line(response, "anseo_project")).toEqual(cleared);
      // AuthKit's own deletion names every attribute but `HttpOnly`.
      expect(written("wos-session")).toEqual({ ...cleared, httpOnly: false });
    });

    it("choosing an organization expires the project", async () => {
      await signIn("multi", {}, { withoutOrganization: true });
      const { POST } = await import("@/app/select-organization/choose/route");
      const response = await POST(
        request("/select-organization/choose", {
          method: "POST",
          headers: { "content-type": "application/x-www-form-urlencoded", ...fromHere },
          body: new URLSearchParams({ organizationId: "org_test_b", returnTo: "/runs" }).toString(),
        }),
      );
      expect(new URL(response.headers.get("location") as string).searchParams.get("organization_id")).toBe(
        "org_test_b",
      );
      expect(line(response, "anseo_project")).toEqual(cleared);
    });

    it("signing in expires the project of whoever was here before", async () => {
      const incomingLogin = request("/login");
      serve(forwardedHeaders(incomingLogin, await run(incomingLogin)));
      const { GET: login } = await import("@/app/login/route");
      const started = await login(request("/login"));
      const pkce: Jar = new Map(cookieWrites().map((w) => [w.name, encodeURIComponent(w.value)]));
      for (const header of started.headers.getSetCookie()) {
        const [pair] = header.split(";");
        pkce.set(pair.slice(0, pair.indexOf("=")), pair.slice(pair.indexOf("=") + 1));
      }
      const authorize = new URL(started.headers.get("location") as string);
      authorize.searchParams.set("test_user", "alice");
      const approved = await fetch(authorize, { redirect: "manual" });
      const callback = new URL(approved.headers.get("location") as string);
      expect(callback.origin).toBe(origin);

      const incoming = request(`${callback.pathname}${callback.search}`, { cookies: pkce });
      serve(incoming.headers);
      const { GET } = await import("@/app/callback/route");
      const landed = await GET(incoming);
      expect(landed.headers.get("location")).toBe(`${origin}/`);
      expect(line(landed, "anseo_project")).toEqual(cleared);
    });
  });
}
