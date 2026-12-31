// @vitest-environment node
// `/callback` and `/invite` carry a credential in the query string: the WorkOS
// `code` and `state`, and the invitation token. None of it may reach a log
// line, an error message, a response the browser keeps, or a `Referer`.
// Both routes are driven through the real proxy and handlers with marker
// values, and everything written to the console or the process streams is
// searched for them.

import { inspect } from "node:util";

import { ignoreLoggingIncomingRequests } from "next/dist/server/dev/log-requests";
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";

import nextConfig from "../../next.config";
import {
  cookieWrites,
  forwardedHeaders,
  ORIGIN,
  request,
  serve,
  sessionCookie,
  startHosted,
  type Hosted,
  type Jar,
} from "../support/hosted";

vi.mock("next/headers", async () => (await import("../support/hosted")).nextHeaders);

const CODE = "MARKERCODE0123456789abcdef";
const STATE = "MARKERSTATE0123456789abcdef";
const INVITATION = "MARKERINVITE0123456789abcdef";

let hosted: Hosted;
let written: string[];

beforeAll(async () => {
  hosted = await startHosted();
});
afterAll(() => hosted.close());

beforeEach(() => {
  hosted.workos.state.failRefresh = false;
  serve(new Headers());
  written = [];
  for (const level of ["log", "info", "warn", "error", "debug", "trace"] as const) {
    vi.spyOn(console, level).mockImplementation((...parts: unknown[]) => {
      // As the console prints them: an error's properties and causes included.
      written.push(parts.map((part) => (typeof part === "string" ? part : inspect(part, { depth: 8 }))).join(" "));
    });
  }
  for (const stream of [process.stdout, process.stderr]) {
    vi.spyOn(stream, "write").mockImplementation(((chunk: unknown) => {
      written.push(String(chunk));
      return true;
    }) as typeof stream.write);
  }
});
afterEach(() => vi.restoreAllMocks());

/** The proxy, then the handler with the headers the proxy forwards. */
async function visit(
  path: string,
  load: () => Promise<{ GET: (incoming: ReturnType<typeof request>) => Promise<Response> }>,
  cookies?: Jar,
) {
  const incoming = request(path, { cookies });
  const { proxy } = await import("@/proxy");
  const gate = await proxy(incoming);
  serve(forwardedHeaders(incoming, gate));
  const response = await (await load()).GET(incoming);
  return { gate, response };
}

const callbackRoute = () => import("@/app/callback/route");
const inviteRoute = () => import("@/app/invite/route");

/**
 * Everything of a response the browser or an intermediary could keep. The
 * proxy's `x-middleware-request-*` entries are not among them: Next.js turns
 * those into the request headers of the handler and sends none to the client.
 */
async function kept(response: Response, { withLocation = true } = {}): Promise<string> {
  const headers = [...response.headers].filter(
    ([name]) => !name.startsWith("x-middleware-request-") && (withLocation || name !== "location"),
  );
  return `${JSON.stringify(headers)}\n${await response.clone().text()}`;
}

const logged = () => written.join("\n");

function expectNoMarker(text: string, markers: string[]) {
  for (const marker of markers) {
    expect(text).not.toContain(marker);
    expect(text).not.toContain(encodeURIComponent(marker));
  }
}

/** Start a real sign-in and stop at the address AuthKit returns to. */
async function startedSignIn() {
  const first = request("/login");
  const { proxy } = await import("@/proxy");
  serve(forwardedHeaders(first, await proxy(first)));
  const { GET: login } = await import("@/app/login/route");
  const started = await login(request("/login"));
  const pkce: Jar = new Map(cookieWrites().map((write) => [write.name, encodeURIComponent(write.value)]));
  for (const line of started.headers.getSetCookie()) {
    const [pair] = line.split(";");
    pkce.set(pair.slice(0, pair.indexOf("=")), pair.slice(pair.indexOf("=") + 1));
  }
  const authorize = new URL(started.headers.get("location") as string);
  authorize.searchParams.set("test_user", "alice");
  const approved = await fetch(authorize, { redirect: "manual" });
  const callback = new URL(approved.headers.get("location") as string);
  return { pkce, callback };
}

describe("/callback", () => {
  it("logs neither the code nor the state of a callback it refuses", async () => {
    const { gate, response } = await visit(`/callback?code=${CODE}&state=${STATE}`, callbackRoute);
    expect(response.status).toBeGreaterThanOrEqual(400);
    // The refusal was logged, so the search below is of a real log line.
    expect(logged()).toContain("/callback");
    expectNoMarker(logged(), [CODE, STATE]);
    expectNoMarker(await kept(gate), [CODE, STATE]);
    expectNoMarker(await kept(response), [CODE, STATE]);
    expect(response.headers.get("Referrer-Policy")).toBe("no-referrer");
  });

  it("logs neither when WorkOS refuses the code", async () => {
    const { pkce, callback } = await startedSignIn();
    const state = callback.searchParams.get("state") as string;
    const { response } = await visit(
      `/callback?code=${CODE}&state=${encodeURIComponent(state)}`,
      callbackRoute,
      pkce,
    );
    expect(response.status).toBeGreaterThanOrEqual(400);
    expect(hosted.workos.state.log.some((made) => made.path === "/user_management/authenticate")).toBe(true);
    expect(logged()).not.toBe("");
    expectNoMarker(logged(), [CODE, state]);
    expectNoMarker(await kept(response), [CODE, state]);
    expect(response.headers.get("Referrer-Policy")).toBe("no-referrer");
  });

  it("logs neither on a successful sign-in, and does not pass them on", async () => {
    const { pkce, callback } = await startedSignIn();
    const code = callback.searchParams.get("code") as string;
    const state = callback.searchParams.get("state") as string;
    const { response } = await visit(`${callback.pathname}${callback.search}`, callbackRoute, pkce);
    expect(response.headers.get("location")).toBe(`${ORIGIN}/`);
    expectNoMarker(logged(), [code, state]);
    expectNoMarker(await kept(response), [code, state]);
    expect(response.headers.get("Referrer-Policy")).toBe("no-referrer");
  });
});

describe("/invite", () => {
  it("logs no invitation token, and hands it to AuthKit only", async () => {
    const { gate, response } = await visit(`/invite?invitation_token=${INVITATION}`, inviteRoute);
    const target = new URL(response.headers.get("location") as string);
    expect(target.origin).toBe(hosted.workos.url);
    expect(target.searchParams.get("invitation_token")).toBe(INVITATION);
    expectNoMarker(logged(), [INVITATION]);
    expectNoMarker(await kept(gate), [INVITATION]);
    expectNoMarker(await kept(response, { withLocation: false }), [INVITATION]);
    expect(response.headers.get("Referrer-Policy")).toBe("no-referrer");
  });

  it("logs no invitation token when the visitor's old session cannot be refreshed", async () => {
    hosted.workos.state.failRefresh = true;
    const dead = await sessionCookie(hosted, "alice", { ttl: -60 });
    const { gate, response } = await visit(
      `/invite?invitation_token=${INVITATION}`,
      inviteRoute,
      new Map([["wos-session", dead.sealed]]),
    );
    expect(response.status).toBe(307);
    expectNoMarker(logged(), [INVITATION]);
    expectNoMarker(await kept(gate), [INVITATION]);
  });

  it("without a token sends the visitor to sign-in with no referrer", async () => {
    const { response } = await visit("/invite", inviteRoute);
    expect(new URL(response.headers.get("location") as string).pathname).toBe("/login");
    expect(response.headers.get("Referrer-Policy")).toBe("no-referrer");
  });
});

describe("the development request log", () => {
  const logging = nextConfig.logging;
  if (!logging) throw new Error("next.config.ts must keep its logging settings");
  // Next.js's own decision, with this app's configuration.
  const ignored = (url: string) =>
    ignoreLoggingIncomingRequests({ url } as Parameters<typeof ignoreLoggingIncomingRequests>[0], logging);

  it.each([
    `/callback?code=${CODE}&state=${STATE}`,
    "/callback",
    `/invite?invitation_token=${INVITATION}`,
    "/invite",
    "/invite/",
  ])("leaves out %s", (url) => {
    expect(ignored(url)).toBe(true);
  });

  it.each(["/", "/runs?tab=failed", "/callbacks", "/invited?x=1", "/api/projects", "/login?returnTo=/invite"])(
    "still prints %s",
    (url) => {
      expect(ignored(url)).toBe(false);
    },
  );
});
