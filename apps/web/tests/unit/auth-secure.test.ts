// @vitest-environment node
// Story 66.2, AC2 and AC7: cookies are Secure on an https deployment, and the
// Turnstile secret never reaches a page, a response or a log.

import { renderToStaticMarkup } from "react-dom/server";
import { afterAll, beforeAll, describe, expect, it, vi } from "vitest";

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
} from "../support/hosted";

vi.mock("next/headers", async () => (await import("../support/hosted")).nextHeaders);

const HTTPS = "https://app.example.test";

let hosted: Hosted;
beforeAll(async () => {
  hosted = await startHosted();
  // Before anything imports AuthKit, which reads it at module load.
  vi.stubEnv("NEXT_PUBLIC_WORKOS_REDIRECT_URI", `${HTTPS}/callback`);
});
afterAll(() => hosted.close());

const run = async (incoming: ReturnType<typeof request>) =>
  (await import("@/proxy")).proxy(incoming);

async function signedOut() {
  const incoming = request("/login");
  serve(forwardedHeaders(incoming, await run(incoming)));
}

describe("cookies on an https deployment", () => {
  it("marks the session cookie Secure at sign-in", async () => {
    await signedOut();
    const { GET: login } = await import("@/app/login/route");
    const started = await login(request("/login"));
    const pkce: Jar = new Map(
      cookieWrites().map((w) => [w.name, encodeURIComponent(w.value)]),
    );
    for (const line of started.headers.getSetCookie()) {
      const [pair] = line.split(";");
      pkce.set(pair.slice(0, pair.indexOf("=")), pair.slice(pair.indexOf("=") + 1));
    }
    const authorize = new URL(started.headers.get("location") as string);
    authorize.searchParams.set("test_user", "alice");
    const approved = await fetch(authorize, { redirect: "manual" });
    const callback = new URL(approved.headers.get("location") as string);
    expect(callback.origin).toBe(HTTPS);
    const incoming = request(`${callback.pathname}${callback.search}`, { cookies: pkce });
    serve(incoming.headers);
    const { GET } = await import("@/app/callback/route");
    const landed = await GET(incoming);

    const written = cookieWrites().find((w) => w.name === "wos-session" && w.value);
    const line = setCookie(landed, "wos-session");
    if (line) expect(line).toMatch(/; Secure/i);
    else expect(written?.options).toMatchObject({ secure: true, httpOnly: true });
  });

  it("marks the proxy's refreshed, project and clearing cookies Secure", async () => {
    const expired = await sessionCookie(hosted, "alice", { ttl: -60 });
    const refreshed = await run(request("/runs", { cookies: new Map([["wos-session", expired.sealed]]) }));
    expect(setCookie(refreshed, "wos-session")).toMatch(/; Secure/i);
    expect(setCookie(refreshed, "anseo_project")).toContain("; Secure");

    hosted.workos.state.failRefresh = true;
    const dead = await sessionCookie(hosted, "alice", { ttl: -60 });
    const cleared = await run(request("/runs", { cookies: new Map([["wos-session", dead.sealed]]) }));
    hosted.workos.state.failRefresh = false;
    for (const name of ["wos-session", "anseo_project"]) {
      expect(setCookie(cleared, name)).toContain("Max-Age=0");
      expect(setCookie(cleared, name)).toContain("; Secure");
    }
  });

  it("marks a chosen project Secure", async () => {
    const { sealed } = await sessionCookie(hosted, "alice");
    const incoming = request("/api/projects/select", {
      cookies: new Map([["wos-session", sealed]]),
    });
    serve(forwardedHeaders(incoming, await run(incoming)));
    const { POST } = await import("@/app/api/projects/select/route");
    const response = await POST(
      request("/api/projects/select", {
        method: "POST",
        headers: { "content-type": "application/json", origin: HTTPS },
        body: JSON.stringify({ name: "alpha-second" }),
      }),
    );
    expect(response.status).toBe(200);
    expect(setCookie(response, "anseo_project")).toContain("; Secure");
  });
});

describe("the Turnstile secret", () => {
  it("is in no sign-up page, response or log", async () => {
    const secret = hosted.env.TURNSTILE_SECRET_KEY;
    const logged: unknown[] = [];
    const spies = (["log", "info", "warn", "error", "debug"] as const).map((level) =>
      vi.spyOn(console, level).mockImplementation((...args) => void logged.push(...args)),
    );
    const seen: string[] = [];

    const { default: SignupPage } = await import("@/app/signup/page");
    for (const error of [undefined, "verification"]) {
      const page = await SignupPage({ searchParams: Promise.resolve({ error }) } as never);
      seen.push(renderToStaticMarkup(page));
    }
    expect(seen[0]).toContain(hosted.env.NEXT_PUBLIC_TURNSTILE_SITE_KEY);

    const { POST } = await import("@/app/signup/verify/route");
    const submit = async (token: string) => {
      await signedOut();
      const response = await POST(
        request("/signup/verify", {
          method: "POST",
          headers: { "content-type": "application/x-www-form-urlencoded", origin: HTTPS },
          body: new URLSearchParams({ "cf-turnstile-response": token }).toString(),
        }),
      );
      seen.push(JSON.stringify([...response.headers]), await response.text());
    };
    await submit("valid-secret-check");
    await submit("forged");
    vi.stubEnv("TURNSTILE_SITEVERIFY_URL", "http://127.0.0.1:1/down");
    await submit("valid-unreachable");
    vi.stubEnv("TURNSTILE_SITEVERIFY_URL", hosted.env.TURNSTILE_SITEVERIFY_URL);
    spies.forEach((spy) => spy.mockRestore());

    for (const text of [...seen, logged.map(String).join("\n")]) {
      expect(text).not.toContain(secret);
    }
  });
});
