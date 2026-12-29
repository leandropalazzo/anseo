// Server-only proxy behind the Citation Intelligence BFF routes. Attaches the
// server-held API key and project, keeps status codes and `Retry-After`, and
// sanitizes every response body.

import { API_BASE_URL, setupHeaders } from "@/lib/api";
import { sanitizeJson } from "@/lib/dashboards/sanitize";

export interface ProxyOptions {
  /** Path segments below `/v1`; each one is encoded. */
  segments: string[];
  /** Query parameters to forward, as `browserName -> upstreamName`. */
  query?: Record<string, string>;
  /** Response keys exempt from sanitizing. */
  preserve?: string[];
  /** Token-authorised route: send no key or project. */
  isPublic?: boolean;
}

function json(status: number, body: unknown, headers: Headers): Response {
  headers.set("Content-Type", "application/json");
  return new Response(JSON.stringify(body), { status, headers });
}

const SAFE_METHODS = new Set(["GET", "HEAD", "OPTIONS"]);

/** `host[:port]` in canonical form, or `null` if it cannot be read. */
function canonicalHost(protocol: string, host: string): string | null {
  try {
    return new URL(`${protocol}//${host.trim()}`).host;
  } catch {
    return null;
  }
}

/**
 * Cross-site request check for mutating methods, which run with the server's
 * API key.
 *
 * Only the host is compared with `Origin`: a TLS-terminating proxy forwards
 * over http, so the scheme seen here need not match the browser's. A request
 * with neither `Origin` nor `Sec-Fetch-Site` is a non-browser client (a script,
 * Playwright's `APIRequestContext`) and is allowed; browsers always send at
 * least `Origin` on a mutating fetch.
 */
function isSameOrigin(request: Request): boolean {
  const site = request.headers.get("sec-fetch-site");
  if (site !== null && site !== "same-origin") return false;

  const origin = request.headers.get("origin");
  if (origin === null) return true;
  // Also rejects `null`, other schemes and anything that is not a bare origin.
  if (!/^https?:\/\/[^/\\?#@\s,]+$/i.test(origin)) return false;
  let from: URL;
  try {
    from = new URL(origin);
  } catch {
    return false;
  }

  const hosts = [
    request.headers.get("host"),
    request.headers.get("x-forwarded-host")?.split(",")[0],
  ].filter((host): host is string => Boolean(host?.trim()));
  if (hosts.length === 0) hosts.push(new URL(request.url).host);
  return hosts.some((host) => canonicalHost(from.protocol, host) === from.host);
}

export async function proxy(request: Request, options: ProxyOptions): Promise<Response> {
  const headers = new Headers({
    "Cache-Control": options.isPublic ? "private, no-store, max-age=0" : "no-store",
  });
  if (options.segments.some((s) => s === "" || s === "." || s === "..")) {
    return json(404, { error: "not_found", message: "not found" }, headers);
  }

  const method = request.method.toUpperCase();
  // Checked before the body is read or anything is sent upstream.
  if (!SAFE_METHODS.has(method) && !isSameOrigin(request)) {
    headers.set("Cache-Control", "no-store");
    return json(
      403,
      { error: "cross_origin_forbidden", message: "Cross-origin requests are not allowed." },
      headers,
    );
  }
  const body = method === "GET" || method === "DELETE" ? undefined : await request.text();

  const search = new URLSearchParams();
  const incoming = new URL(request.url).searchParams;
  for (const [from, to] of Object.entries(options.query ?? {})) {
    const value = incoming.get(from);
    if (value !== null) search.set(to, value);
  }
  const suffix = search.size > 0 ? `?${search.toString()}` : "";
  const path = options.segments.map(encodeURIComponent).join("/");

  let upstream: Response;
  try {
    const upstreamHeaders: Record<string, string> = options.isPublic
      ? {}
      : await setupHeaders(Boolean(body));
    upstream = await fetch(`${API_BASE_URL}/v1/${path}${suffix}`, {
      method,
      headers: upstreamHeaders,
      body: body || undefined,
      cache: "no-store",
    });
  } catch {
    return json(
      502,
      { error: "upstream_unavailable", message: "The service could not be reached." },
      headers,
    );
  }

  for (const name of ["retry-after", "x-robots-tag", "referrer-policy"]) {
    const value = upstream.headers.get(name);
    if (value) headers.set(name, value);
  }

  if (upstream.status === 204) return new Response(null, { status: 204, headers });

  const text = await upstream.text();
  let parsed: unknown;
  try {
    parsed = text ? JSON.parse(text) : {};
  } catch {
    // Never relay an unstructured body: it could quote anything.
    return json(
      upstream.ok ? 502 : upstream.status,
      { error: "upstream_error", message: "The request could not be completed." },
      headers,
    );
  }
  return json(upstream.status, sanitizeJson(parsed, new Set(options.preserve)), headers);
}
