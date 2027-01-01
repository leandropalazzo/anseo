// Hosted-mode harness for vitest (Story 66.2). The real proxy, route handlers
// and AuthKit SDK run against a local mock WorkOS and fake API. Only
// `next/headers` is replaced: each test file must call
//
//   vi.mock("next/headers", async () => (await import("../support/hosted")).nextHeaders);

import { randomBytes } from "node:crypto";
import { realpathSync } from "node:fs";
import { createRequire } from "node:module";
import path from "node:path";
import { pathToFileURL } from "node:url";

import { NextRequest } from "next/server";
import { vi } from "vitest";

import { startFakeApi } from "./fake-api.mjs";
import { startMockWorkOs } from "./mock-workos.mjs";

export const APP = "http://app.localhost.test:3000";
// The redirect URI must be https or loopback.
export const ORIGIN = "http://127.0.0.1:3999";

export type Jar = Map<string, string>;

interface CookieWrite {
  name: string;
  value: string;
  options?: Record<string, unknown>;
}

const current = { headers: new Headers(), writes: [] as CookieWrite[] };

export function parseCookies(header: string | null): Jar {
  const jar: Jar = new Map();
  for (const part of (header ?? "").split(";")) {
    const at = part.indexOf("=");
    if (at > 0) jar.set(part.slice(0, at).trim(), part.slice(at + 1).trim());
  }
  return jar;
}

export const cookieHeader = (jar: Jar): string => [...jar].map(([k, v]) => `${k}=${v}`).join("; ");

function cookieStore() {
  const jar = parseCookies(current.headers.get("cookie"));
  const read = (name: string) =>
    jar.has(name) ? { name, value: decodeURIComponent(jar.get(name) as string) } : undefined;
  return {
    get: read,
    getAll: () => [...jar.keys()].map((name) => read(name)),
    has: (name: string) => jar.has(name),
    set: (first: string | (CookieWrite & Record<string, unknown>), value?: string, options?: Record<string, unknown>) => {
      const write =
        typeof first === "string"
          ? { name: first, value: value ?? "", options }
          : { name: first.name, value: first.value, options: first };
      current.writes.push(write);
      if (write.value) jar.set(write.name, encodeURIComponent(write.value));
      else jar.delete(write.name);
      current.headers.set("cookie", cookieHeader(jar));
    },
    delete: (target: string | ({ name: string } & Record<string, unknown>)) => {
      const { name, ...attributes } = typeof target === "string" ? { name: target } : target;
      // Next.js expires the cookie with whatever attributes the caller named.
      current.writes.push({ name, value: "", options: { ...attributes, maxAge: 0 } });
      jar.delete(name);
      current.headers.set("cookie", cookieHeader(jar));
    },
  };
}

export const nextHeaders = {
  headers: async () => current.headers,
  cookies: async () => cookieStore(),
};

/** What the next server render or route handler will see. */
export function serve(headers: Headers): void {
  current.headers = new Headers(headers);
  current.writes = [];
}

export const cookieWrites = () => current.writes;

export async function startHosted() {
  const workos = await startMockWorkOs();
  const api = await startFakeApi();
  const env: Record<string, string> = {
    ANSEO_WEB_AUTH_MODE: "workos",
    ANSEO_API_BASE_URL: api.url,
    ANSEO_API_KEY: randomBytes(16).toString("hex"),
    WORKOS_CLIENT_ID: workos.clientId,
    WORKOS_API_KEY: `sk_test_${randomBytes(16).toString("hex")}`,
    WORKOS_COOKIE_PASSWORD: randomBytes(32).toString("hex"),
    NEXT_PUBLIC_WORKOS_REDIRECT_URI: `${ORIGIN}/callback`,
    WORKOS_API_HOSTNAME: "127.0.0.1",
    WORKOS_API_HTTPS: "false",
    WORKOS_API_PORT: String(workos.port),
    WORKOS_ISSUER: workos.issuer,
    TURNSTILE_SECRET_KEY: randomBytes(16).toString("hex"),
    NEXT_PUBLIC_TURNSTILE_SITE_KEY: "test-site-key",
    TURNSTILE_SITEVERIFY_URL: `${workos.url}/turnstile/siteverify`,
  };
  for (const [name, value] of Object.entries(env)) vi.stubEnv(name, value);

  return {
    workos,
    api,
    env,
    close: async () => {
      await Promise.all([workos.close(), api.close()]);
      vi.unstubAllEnvs();
    },
  };
}

export type Hosted = Awaited<ReturnType<typeof startHosted>>;

/** Unset every hosted setting, as a self-host deployment has none. */
export function stubSelfHost(hosted: Hosted): () => void {
  for (const name of Object.keys(hosted.env)) {
    if (name === "ANSEO_WEB_AUTH_MODE" || /^(NEXT_PUBLIC_)?WORKOS_/.test(name)) vi.stubEnv(name, "");
  }
  return () => {
    for (const [name, value] of Object.entries(hosted.env)) vi.stubEnv(name, value);
  };
}

/** A sealed `wos-session` cookie for a session the mock issued. */
export async function sessionCookie(
  hosted: Hosted,
  user: string,
  options: { ttl?: number; organizationId?: string; withoutOrganization?: boolean } = {},
) {
  // Sealed with AuthKit's own `iron-session` (pnpm does not hoist it). Its
  // `saveSession` cannot be used: it refuses to seal an expired token.
  const authkit = realpathSync(path.resolve("node_modules/@workos-inc/authkit-nextjs"));
  const entry = createRequire(path.join(authkit, "package.json")).resolve("iron-session");
  const { sealData } = (await import(/* @vite-ignore */ pathToFileURL(entry).href)) as {
    sealData: (data: unknown, options: { password: string; ttl: number }) => Promise<string>;
  };
  const issued = hosted.workos.session(user, {
    ...options,
    ...(options.withoutOrganization ? { organizationId: "none" } : {}),
  });
  const sealed = await sealData(
    {
      accessToken: issued.access_token,
      refreshToken: issued.refresh_token,
      user: {
        object: "user",
        id: issued.user.id,
        email: issued.user.email,
        emailVerified: true,
        firstName: null,
        lastName: null,
        profilePictureUrl: null,
        createdAt: issued.user.created_at,
        updatedAt: issued.user.updated_at,
      },
    },
    { password: hosted.env.WORKOS_COOKIE_PASSWORD, ttl: 0 },
  );
  return { sealed, accessToken: issued.access_token };
}

export function request(
  path: string,
  { method = "GET", cookies, headers = {}, body }: {
    method?: string;
    cookies?: Jar;
    headers?: Record<string, string>;
    body?: BodyInit;
  } = {},
): NextRequest {
  const all = new Headers({ host: new URL(ORIGIN).host, ...headers });
  if (cookies?.size) all.set("cookie", cookieHeader(cookies));
  return new NextRequest(new URL(path, ORIGIN), { method, headers: all, body });
}

export const sameOrigin = { origin: ORIGIN, "sec-fetch-site": "same-origin" };

/** The request headers a handler receives after this proxy response. */
export function forwardedHeaders(original: Request, response: Response): Headers {
  const names = response.headers.get("x-middleware-override-headers");
  if (names === null) return new Headers(original.headers);
  const headers = new Headers();
  for (const name of names.split(",")) {
    const value = response.headers.get(`x-middleware-request-${name}`);
    if (value !== null) headers.set(name, value);
  }
  return headers;
}

export const passedThrough = (response: Response): boolean =>
  response.headers.get("x-middleware-next") === "1";

export const setCookie = (response: Response, name: string): string | undefined =>
  response.headers.getSetCookie().findLast((line) => line.startsWith(`${name}=`));

/** Run the proxy, then make its forwarded headers current for the handler. */
export async function throughProxy(incoming: NextRequest) {
  const { proxy } = await import("@/proxy");
  const response = await proxy(incoming);
  if (passedThrough(response)) serve(forwardedHeaders(incoming, response));
  return response;
}
