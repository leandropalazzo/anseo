// Server-only proxy behind the Citation Intelligence BFF routes. Attaches the
// server-held API key and project, keeps status codes and `Retry-After`, and
// sanitizes every response body.

import { API_BASE_URL, setupHeaders } from "@/lib/api";
import { sanitizeJson } from "@/lib/dashboards/sanitize";

export const ROLE_HEADER = "X-Anseo-Role";
export const ROLE_COOKIE = "anseo_role";

const ROLE_PATTERN = /^[a-z_]{1,32}$/;

export interface ProxyOptions {
  /** Path segments below `/v1`; each one is encoded. */
  segments: string[];
  /** Query parameters to forward, as `browserName -> upstreamName`. */
  query?: Record<string, string>;
  /** Response keys exempt from sanitizing. */
  preserve?: string[];
  /** Token-authorised route: send no key, project or role. */
  isPublic?: boolean;
}

function roleFrom(request: Request): string | null {
  const header = request.headers.get(ROLE_HEADER);
  const cookie = request.headers
    .get("cookie")
    ?.split(";")
    .map((part) => part.trim().split("="))
    .find(([name]) => name === ROLE_COOKIE)?.[1];
  const role = (header ?? cookie)?.toLowerCase();
  return role && ROLE_PATTERN.test(role) ? role : null;
}

function json(status: number, body: unknown, headers: Headers): Response {
  headers.set("Content-Type", "application/json");
  return new Response(JSON.stringify(body), { status, headers });
}

export async function proxy(request: Request, options: ProxyOptions): Promise<Response> {
  const headers = new Headers({ "Cache-Control": "no-store" });
  if (options.segments.some((s) => s === "" || s === "." || s === "..")) {
    return json(404, { error: "not_found", message: "not found" }, headers);
  }

  const method = request.method.toUpperCase();
  const body = method === "GET" || method === "DELETE" ? undefined : await request.text();

  const search = new URLSearchParams();
  const incoming = new URL(request.url).searchParams;
  for (const [from, to] of Object.entries(options.query ?? {})) {
    const value = incoming.get(from);
    if (value !== null) search.set(to, value);
  }
  const suffix = search.size > 0 ? `?${search.toString()}` : "";
  const path = options.segments.map(encodeURIComponent).join("/");

  const role = options.isPublic ? null : roleFrom(request);
  let upstream: Response;
  try {
    const upstreamHeaders: Record<string, string> = options.isPublic
      ? {}
      : await setupHeaders(Boolean(body));
    if (role) upstreamHeaders[ROLE_HEADER] = role;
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
  const effectiveRole = upstream.headers.get(ROLE_HEADER) ?? role;
  if (effectiveRole) headers.set(ROLE_HEADER, effectiveRole);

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
