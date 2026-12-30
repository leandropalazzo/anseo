// Server-only proxy behind the Citation Intelligence BFF routes. Calls the API
// as the signed-in user (hosted) or with the server-held key (self-host), keeps status codes and `Retry-After`, and
// sanitizes every response body.

import { API_BASE_URL } from "@/lib/api";
import { isHostedMode } from "@/lib/auth/mode";
import { crossOriginForbidden, isSameOrigin } from "@/lib/auth/same-origin";
import { apiFetch } from "@/lib/auth/upstream";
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

export async function proxy(request: Request, options: ProxyOptions): Promise<Response> {
  const headers = new Headers({
    "Cache-Control": options.isPublic ? "private, no-store, max-age=0" : "no-store",
  });
  if (options.segments.some((s) => s === "" || s === "." || s === "..")) {
    return json(404, { error: "not_found", message: "not found" }, headers);
  }

  const method = request.method.toUpperCase();
  // Checked before the body is read or anything is sent upstream.
  if (!SAFE_METHODS.has(method) && !isSameOrigin(request, isHostedMode())) {
    return crossOriginForbidden();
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
    // A public share link never touches the session or any credential.
    upstream = options.isPublic
      ? await fetch(`${API_BASE_URL}/v1/${path}${suffix}`, {
          method,
          headers: {},
          body: body || undefined,
          cache: "no-store",
        })
      : await apiFetch(`/v1/${path}${suffix}`, {
          method,
          json: Boolean(body),
          body: body || undefined,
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

  if (options.isPublic && isHostedMode()) {
    headers.set("X-Robots-Tag", headers.get("X-Robots-Tag") ?? "noindex, nofollow");
    headers.set("Referrer-Policy", "no-referrer");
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
