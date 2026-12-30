// Request gate (Next.js 16 `proxy`, formerly `middleware`).
//
// Self-host: auto-select the first active project on first visit (ADR-004).
// When no anseo_project cookie is present the proxy routes send no
// X-Anseo-Project header, so the backend's sole-active-project fallback (tier
// 3) fires. In multi-project deployments tier 3 returns 404, breaking every
// page that loads data on mount, so the cookie is set server-side on the first
// navigation.
//
// Hosted (Story 66.2): deny by default. Every path outside the public
// allowlist needs an AuthKit session, the session is refreshed here (where
// cookies can be written), and the project cookie only ever names a project
// the API returns for that user.

import { NextRequest, NextResponse } from "next/server";

import { chooseProject, probeProjects, type ProjectProbe } from "@/lib/auth/api-probe";
import { refuseIncompleteBody } from "@/lib/auth/body-limit";
import { appOrigin, getAuthMode } from "@/lib/auth/mode";
import { AUTH_ROUTES, HEALTH_PATH, isSharePath, isStaticPath } from "@/lib/auth/paths";
import { coalesceRefreshes } from "@/lib/auth/refresh-coalescer";
import { PROJECT_COOKIE, PROJECT_COOKIE_MAX_AGE } from "@/lib/projects";

interface ProjectsPayload {
  projects?: Array<{ name: string }>;
}

/** Token-authorised pages: an anonymous visitor must learn nothing about projects. */
const PUBLIC_PREFIXES = ["/shared/", "/api/shared/"];

/** Self-host only runs on page navigations: no API, internals or assets. */
const SELF_HOST_PATHS =
  /^\/(?!api\/|_next\/|favicon\.ico|.*\.(?:png|jpg|jpeg|svg|ico|css|js|woff2?|ttf)).*$/;

async function selfHost(req: NextRequest): Promise<NextResponse> {
  if (!SELF_HOST_PATHS.test(req.nextUrl.pathname)) return NextResponse.next();
  if (PUBLIC_PREFIXES.some((prefix) => req.nextUrl.pathname.startsWith(prefix))) {
    return NextResponse.next();
  }

  // Fast path: project already selected — nothing to do.
  if (req.cookies.get(PROJECT_COOKIE)?.value) {
    return NextResponse.next();
  }

  const apiBase = process.env.ANSEO_API_BASE_URL ?? "http://127.0.0.1:8080";
  const apiKey = process.env.ANSEO_API_KEY;
  const headers: Record<string, string> = {};
  if (apiKey) headers["X-Anseo-API-Key"] = apiKey;

  try {
    const r = await fetch(`${apiBase}/v1/projects`, {
      headers,
      cache: "no-store",
    });
    if (r.ok) {
      const data = (await r.json()) as ProjectsPayload;
      const first = data.projects?.[0]?.name;
      if (first) {
        const res = NextResponse.next();
        res.cookies.set(PROJECT_COOKIE, first, {
          path: "/",
          httpOnly: true,
          sameSite: "lax",
          maxAge: PROJECT_COOKIE_MAX_AGE,
        });
        return res;
      }
    }
  } catch {
    // API unreachable — let the request through; the page will show its own error.
  }

  return NextResponse.next();
}

// ─── Hosted ─────────────────────────────────────────────────────────────────

const sessionCookieName = () => process.env.WORKOS_COOKIE_NAME || "wos-session";

/** Development-only endpoints of the Next.js dev server. */
function isDevInternal(pathname: string): boolean {
  return (
    process.env.NODE_ENV !== "production" &&
    (pathname.startsWith("/_next/webpack-hmr") || pathname.startsWith("/_next/hmr"))
  );
}

function cookiePairs(header: string | null): Map<string, string> {
  const pairs = new Map<string, string>();
  for (const part of (header ?? "").split(";")) {
    const at = part.indexOf("=");
    if (at > 0) pairs.set(part.slice(0, at).trim(), part.slice(at + 1).trim());
  }
  return pairs;
}

function cookieHeader(pairs: Map<string, string>): string {
  return [...pairs].map(([name, value]) => `${name}=${value}`).join("; ");
}

/** The session cookie a response is about to set, if any. */
function issuedSession(headers: Headers): string | undefined {
  const prefix = `${sessionCookieName()}=`;
  const line = headers.getSetCookie().findLast((value) => value.startsWith(prefix));
  return line?.slice(prefix.length).split(";")[0] || undefined;
}

function isHttps(request: NextRequest): boolean {
  return (
    request.nextUrl.protocol === "https:" ||
    (process.env.NEXT_PUBLIC_WORKOS_REDIRECT_URI ?? "").startsWith("https:")
  );
}

function setCookieLine(request: NextRequest, name: string, value: string, maxAge: number): string {
  const domain =
    name === sessionCookieName() && process.env.WORKOS_COOKIE_DOMAIN
      ? `; Domain=${process.env.WORKOS_COOKIE_DOMAIN}`
      : "";
  const secure = isHttps(request) ? "; Secure" : "";
  return `${name}=${encodeURIComponent(value)}; Path=/; Max-Age=${maxAge}; HttpOnly; SameSite=Lax${domain}${secure}`;
}

async function hosted(request: NextRequest): Promise<NextResponse> {
  const { pathname } = request.nextUrl;
  // Share links never read, set or refresh a session. The callback creates one.
  if (
    isSharePath(pathname) ||
    isStaticPath(pathname) ||
    isDevInternal(pathname) ||
    pathname === HEALTH_PATH ||
    pathname === "/callback"
  ) {
    return NextResponse.next();
  }

  const { authkit, handleAuthkitProxy, partitionAuthkitHeaders, applyResponseHeaders, getWorkOS } =
    await import("@workos-inc/authkit-nextjs");
  coalesceRefreshes(getWorkOS().userManagement);

  let refreshFailed = false;
  const onSessionRefreshError = () => {
    refreshFailed = true;
  };
  let auth = await authkit(request, { onSessionRefreshError });

  const isApi = pathname.startsWith("/api/");
  const hasCookie = request.cookies.has(sessionCookieName());

  /** AuthKit's headers, plus an expired session cookie when the session is over. */
  const headersFor = (source: Headers, clear: boolean) => {
    const headers = new Headers(source);
    if (clear) {
      headers.append("Set-Cookie", setCookieLine(request, sessionCookieName(), "", 0));
      headers.append("Set-Cookie", setCookieLine(request, PROJECT_COOKIE, "", 0));
    }
    return headers;
  };

  if (AUTH_ROUTES.includes(pathname)) {
    return handleAuthkitProxy(request, headersFor(auth.headers, refreshFailed && hasCookie));
  }

  const unauthenticated = (clear: boolean, redirectTo: string | undefined): NextResponse => {
    const headers = headersFor(auth.headers, clear);
    const navigation = request.method === "GET" || request.method === "HEAD";
    if (!isApi && navigation && redirectTo) {
      return handleAuthkitProxy(request, headers, { redirect: redirectTo });
    }
    const { responseHeaders } = partitionAuthkitHeaders(request, headers);
    return applyResponseHeaders(
      NextResponse.json(
        { error: "unauthenticated", message: "Sign in to continue." },
        { status: 401, headers: { "Cache-Control": "no-store" } },
      ),
      responseHeaders,
    );
  };

  if (!auth.session.user) {
    return unauthenticated(refreshFailed && hasCookie, auth.authorizationUrl);
  }

  // API handlers resolve the project and handle refusals themselves; the
  // organization step must not ask the API, which would refuse it again.
  // The chooser and the form it posts to: asking the API here would only be
  // answered with `organization_selection_required` again.
  const choosingOrganization =
    pathname === "/select-organization" || pathname.startsWith("/select-organization/");
  if (isApi || choosingOrganization) {
    const { requestHeaders, responseHeaders } = partitionAuthkitHeaders(request, auth.headers);
    // A handler that refreshes again must hold the unspent refresh token.
    const issued = issuedSession(responseHeaders);
    if (issued) {
      const cookies = cookiePairs(requestHeaders.get("cookie"));
      cookies.set(sessionCookieName(), issued);
      requestHeaders.set("cookie", cookieHeader(cookies));
    }
    return applyResponseHeaders(
      NextResponse.next({ request: { headers: requestHeaders } }),
      responseHeaders,
    );
  }

  const redirectWithSession = (path: string) =>
    handleAuthkitProxy(request, auth.headers, { redirect: new URL(path, appOrigin()) });

  let probe: ProjectProbe = await probeProjects(auth.session.accessToken as string);

  if (probe.kind === "rejected") {
    // The API refused the token: refresh once, forcing it, and ask once more.
    const previous = auth.session.accessToken;
    const retryHeaders = new Headers(request.headers);
    const issued = issuedSession(auth.headers);
    if (issued) {
      const cookies = cookiePairs(retryHeaders.get("cookie"));
      cookies.set(sessionCookieName(), issued);
      retryHeaders.set("cookie", cookieHeader(cookies));
    }
    const refreshed = await authkit(new NextRequest(request.url, { headers: retryHeaders }), {
      refreshBufferSeconds: Number.MAX_SAFE_INTEGER,
      onSessionRefreshError,
    });
    auth = refreshed;
    const returnPath = `${pathname}${request.nextUrl.search}`;
    const signInAt = (path: string) => {
      const target = new URL(path, appOrigin());
      target.searchParams.set("returnTo", returnPath);
      return unauthenticated(true, target.toString());
    };
    // A failed proactive refresh hands back the same token.
    if (!refreshed.session.user || refreshed.session.accessToken === previous) {
      return signInAt("/login");
    }
    probe = await probeProjects(refreshed.session.accessToken as string);
    // Refused twice: drop the session and stop on a page the user must act on.
    // Going straight to AuthKit could sign them back in and go round again.
    if (probe.kind === "rejected") return signInAt("/sign-in-again");
  }

  if (probe.kind === "unmapped") return redirectWithSession("/no-workspace");

  if (probe.kind === "select_organization") {
    const returnTo = encodeURIComponent(`${pathname}${request.nextUrl.search}`);
    return redirectWithSession(`/select-organization?returnTo=${returnTo}`);
  }

  const { requestHeaders, responseHeaders } = partitionAuthkitHeaders(request, auth.headers);
  const cookies = cookiePairs(requestHeaders.get("cookie"));
  const session = issuedSession(responseHeaders);
  // Route handlers and renders must see the refreshed, unspent session.
  if (session) cookies.set(sessionCookieName(), session);

  const current = request.cookies.get(PROJECT_COOKIE)?.value;
  // A 403 means this user cannot list projects, so no cookie may stand.
  const visible =
    probe.kind === "ok" ? probe.names : probe.status === 403 ? ([] as string[]) : null;
  if (visible) {
    const project = chooseProject(visible, current);
    if (project !== current) {
      if (project) {
        cookies.set(PROJECT_COOKIE, encodeURIComponent(project));
        responseHeaders.append(
          "Set-Cookie",
          setCookieLine(request, PROJECT_COOKIE, project, PROJECT_COOKIE_MAX_AGE),
        );
      } else {
        cookies.delete(PROJECT_COOKIE);
        responseHeaders.append("Set-Cookie", setCookieLine(request, PROJECT_COOKIE, "", 0));
      }
    }
  }
  if (cookies.size > 0) requestHeaders.set("cookie", cookieHeader(cookies));
  else requestHeaders.delete("cookie");

  return applyResponseHeaders(
    NextResponse.next({ request: { headers: requestHeaders } }),
    responseHeaders,
  );
}

export async function proxy(req: NextRequest): Promise<NextResponse> {
  let mode;
  try {
    mode = getAuthMode();
  } catch {
    // Instrumentation stops a misconfigured server; this is the second lock.
    return NextResponse.json({ error: "misconfigured" }, { status: 500 });
  }
  const refused = refuseIncompleteBody(req, mode === "workos");
  if (refused) return new NextResponse(refused.body, refused);
  return mode === "workos" ? hosted(req) : selfHost(req);
}

export const config = {
  // Everything but build output: hosted mode is deny-by-default, so a path that
  // merely looks like an asset must still be checked.
  matcher: ["/((?!_next/static|_next/image).*)"],
};
