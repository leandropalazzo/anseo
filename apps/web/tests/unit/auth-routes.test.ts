// @vitest-environment node
// Story 66.2: sign-in, callback, sign-out, invitation, sign-up (Turnstile) and
// organization selection, through the real AuthKit SDK.

import { renderToStaticMarkup } from "react-dom/server";
import { afterAll, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";

import {
  cookieWrites,
  ORIGIN,
  request,
  sameOrigin,
  serve,
  sessionCookie,
  setCookie,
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
  hosted.workos.state.log.length = 0;
  serve(new Headers());
});

const location = (response: Response) => new URL(response.headers.get("location") as string);

/** `name -> value` for every cookie the SDK wrote through `cookies()`. */
const written = (): Jar =>
  new Map(cookieWrites().map((write) => [write.name, encodeURIComponent(write.value)]));

async function signedIn(user: string, options = {}) {
  const { sealed } = await sessionCookie(hosted, user, options);
  const jar: Jar = new Map([["wos-session", sealed]]);
  serve(request("/", { cookies: jar }).headers);
  // What the proxy would add, which `withAuth` requires.
  const { proxy } = await import("@/proxy");
  const { forwardedHeaders } = await import("../support/hosted");
  const incoming = request("/login", { cookies: jar });
  serve(forwardedHeaders(incoming, await proxy(incoming)));
  return jar;
}

async function signedOut() {
  const { proxy } = await import("@/proxy");
  const { forwardedHeaders } = await import("../support/hosted");
  const incoming = request("/login");
  serve(forwardedHeaders(incoming, await proxy(incoming)));
}

/** Sign in as `user` through `/login`, the mock sign-in page and `/callback`. */
async function signInThrough(user: string, returnTo: string) {
  await signedOut();
  const { GET: login } = await import("@/app/login/route");
  const started = await login(request(`/login?returnTo=${encodeURIComponent(returnTo)}`));
  expect(started.status).toBe(307);
  const pkce = written();
  for (const line of started.headers.getSetCookie()) {
    const [pair] = line.split(";");
    pkce.set(pair.slice(0, pair.indexOf("=")), pair.slice(pair.indexOf("=") + 1));
  }
  const authorize = location(started);
  authorize.searchParams.set("test_user", user);
  const approved = await fetch(authorize, { redirect: "manual" });
  const callback = new URL(approved.headers.get("location") as string);
  expect(callback.pathname).toBe("/callback");

  const incoming = request(`${callback.pathname}${callback.search}`, { cookies: pkce });
  serve(incoming.headers);
  const { GET } = await import("@/app/callback/route");
  return GET(incoming);
}

describe("sign-in", () => {
  it("round-trips through AuthKit to the page asked for", async () => {
    const landed = await signInThrough("alice", "/runs?tab=failed");
    expect(landed.headers.get("location")).toBe(`${ORIGIN}/runs?tab=failed`);
    const written = [...landed.headers.getSetCookie(), ...cookieWrites().map((w) => w.name)];
    expect(written.some((line) => line.startsWith("wos-session"))).toBe(true);
    expect(setCookie(landed, "anseo_project")).toContain("Max-Age=0");
  });

  it.each(["//evil.example", "/\\evil.example", "https://evil.example", "/%2F%2Fevil.example"])(
    "never leaves this origin for returnTo=%s",
    async (target) => {
      const landed = await signInThrough("alice", target);
      expect(landed.headers.get("location")).toBe(`${ORIGIN}/`);
    },
  );

  it("rejects a callback whose state was not issued to this browser", async () => {
    const incoming = request("/callback?code=stolen&state=forged");
    serve(incoming.headers);
    const { GET } = await import("@/app/callback/route");
    const log = vi.spyOn(console, "error").mockImplementation(() => {});
    const response = await GET(incoming);
    log.mockRestore();
    expect(response.status).toBeGreaterThanOrEqual(400);
    expect(setCookie(response, "wos-session")).toBeUndefined();
  });

  it("does not send an already signed-in, unknown identity round a loop", async () => {
    await signedIn("stranger");
    const { GET } = await import("@/app/login/route");
    const response = await GET(request("/login?returnTo=/runs"));
    expect(location(response).pathname).toBe("/no-workspace");
  });

  it("returns a signed-in user straight to the page", async () => {
    await signedIn("alice");
    const { GET } = await import("@/app/login/route");
    const response = await GET(request("/login?returnTo=/runs"));
    expect(response.headers.get("location")).toBe(`${ORIGIN}/runs`);
  });
});

describe("sign-out", () => {
  it("has no GET handler", async () => {
    expect(Object.keys(await import("@/app/logout/route"))).toEqual(["POST"]);
  });

  it("refuses a cross-site request and keeps the session", async () => {
    await signedIn("alice");
    const { POST } = await import("@/app/logout/route");
    const response = await POST(
      request("/logout", { method: "POST", headers: { origin: "https://evil.example" } }),
    );
    expect(response.status).toBe(403);
    expect(cookieWrites()).toHaveLength(0);
  });

  it("ends the session at WorkOS with a 303", async () => {
    await signedIn("alice");
    const { POST } = await import("@/app/logout/route");
    const response = await POST(request("/logout", { method: "POST", headers: sameOrigin }));
    expect(response.status).toBe(303);
    expect(location(response).origin).toBe(hosted.workos.url);
    expect(location(response).pathname).toBe("/user_management/sessions/logout");
    expect(location(response).searchParams.get("return_to")).toBe(ORIGIN);
    expect(cookieWrites().find((write) => write.name === "wos-session")?.value).toBe("");
    expect(setCookie(response, "anseo_project")).toContain("Max-Age=0");
  });
});

describe("invitation", () => {
  it("carries the token to AuthKit", async () => {
    await signedOut();
    const { GET } = await import("@/app/invite/route");
    const response = await GET(request("/invite?invitation_token=inv_123"));
    expect(location(response).origin).toBe(hosted.workos.url);
    expect(location(response).searchParams.get("invitation_token")).toBe("inv_123");
    expect(hosted.api.state.requests).toHaveLength(0);
  });

  it("without a token goes to sign-in", async () => {
    const { GET } = await import("@/app/invite/route");
    expect(location(await GET(request("/invite"))).pathname).toBe("/login");
  });
});

describe("sign-up and Turnstile", () => {
  const submit = async (token: string | null, headers: Record<string, string> = sameOrigin) => {
    await signedOut();
    const form = new URLSearchParams();
    if (token !== null) form.set("cf-turnstile-response", token);
    const { POST } = await import("@/app/signup/verify/route");
    return POST(
      request("/signup/verify", {
        method: "POST",
        headers: { "content-type": "application/x-www-form-urlencoded", ...headers },
        body: form.toString(),
      }),
    );
  };

  it.each([
    null,
    "",
    "forged",
    "expired-token",
    "x".repeat(3000),
    "valid-elsewhere-1",
    "valid-noaction-1",
  ])(
    "refuses token %s without starting sign-up",
    async (token) => {
      const response = await submit(token);
      expect(location(response).pathname).toBe("/signup");
      expect(location(response).searchParams.get("error")).toBe("verification");
      expect(cookieWrites()).toHaveLength(0);
    },
  );

  it("accepts a valid token once", async () => {
    const first = await submit("valid-once");
    expect(location(first).origin).toBe(hosted.workos.url);
    expect(location(first).searchParams.get("screen_hint")).toBe("sign-up");
    const reused = await submit("valid-once");
    expect(location(reused).pathname).toBe("/signup");
  });

  it("refuses a cross-site submission before calling Siteverify", async () => {
    const response = await submit("valid-cross", { origin: "https://evil.example" });
    expect(response.status).toBe(403);
    expect(hosted.workos.state.log.filter((e) => e.path.startsWith("/turnstile"))).toHaveLength(0);
  });

  it("rejects when Siteverify cannot be reached", async () => {
    vi.stubEnv("TURNSTILE_SITEVERIFY_URL", "http://127.0.0.1:1/down");
    const response = await submit("valid-unreachable");
    vi.stubEnv("TURNSTILE_SITEVERIFY_URL", hosted.env.TURNSTILE_SITEVERIFY_URL);
    expect(location(response).pathname).toBe("/signup");
  });
});

describe("organization selection", () => {
  const choose = async (organizationId: string, returnTo = "/runs") => {
    const { POST } = await import("@/app/select-organization/choose/route");
    return POST(
      request("/select-organization/choose", {
        method: "POST",
        headers: { "content-type": "application/x-www-form-urlencoded", ...sameOrigin },
        body: new URLSearchParams({ organizationId, returnTo }).toString(),
      }),
    );
  };

  it("re-authenticates into an organization the user belongs to", async () => {
    await signedIn("multi", { withoutOrganization: true });
    const response = await choose("org_test_b");
    expect(location(response).searchParams.get("organization_id")).toBe("org_test_b");
    expect(setCookie(response, "anseo_project")).toContain("Max-Age=0");
  });

  it("lands on the page asked for after choosing", async () => {
    await signedIn("multi", { withoutOrganization: true });
    const started = await choose("org_test_b", "/runs?tab=failed");
    const pkce = written();
    for (const line of started.headers.getSetCookie()) {
      const [pair] = line.split(";");
      pkce.set(pair.slice(0, pair.indexOf("=")), pair.slice(pair.indexOf("=") + 1));
    }
    const authorize = location(started);
    authorize.searchParams.set("test_user", "multi");
    const approved = await fetch(authorize, { redirect: "manual" });
    const callback = new URL(approved.headers.get("location") as string);
    const incoming = request(`${callback.pathname}${callback.search}`, { cookies: pkce });
    serve(incoming.headers);
    const { GET } = await import("@/app/callback/route");
    const landed = await GET(incoming);
    expect(landed.headers.get("location")).toBe(`${ORIGIN}/runs?tab=failed`);
  });

  it.each([
    ["alice", false],
    ["multi", true],
  ])("describes %s's memberships truthfully", async (user, several) => {
    await signedIn(user);
    const { default: Chooser } = await import("@/app/select-organization/page");
    const chooser = renderToStaticMarkup(await Chooser({ searchParams: Promise.resolve({}) }));
    expect(chooser.includes("more than one organization")).toBe(several);
    const { default: NoWorkspace } = await import("@/app/no-workspace/page");
    const stuck = renderToStaticMarkup(await NoWorkspace());
    expect(stuck.includes("Choose another organization")).toBe(several);
  });

  it("refuses an organization the user does not belong to", async () => {
    await signedIn("alice");
    const response = await choose("org_test_b");
    expect(location(response).pathname).toBe("/select-organization");
    expect(location(response).searchParams.get("error")).toBe("1");
  });
});

describe("self-host", () => {
  it("has none of the hosted routes", async () => {
    const restore = stubSelfHost(hosted);
    const gets = [
      await import("@/app/login/route"),
      await import("@/app/invite/route"),
      await import("@/app/callback/route"),
    ];
    const posts = [
      await import("@/app/logout/route"),
      await import("@/app/signup/verify/route"),
      await import("@/app/select-organization/choose/route"),
    ];
    for (const { GET } of gets) {
      expect((await GET(request("/x"))).status).toBe(404);
    }
    for (const { POST } of posts) {
      expect((await POST(request("/x", { method: "POST" }))).status).toBe(404);
    }
    restore();
  });
});
