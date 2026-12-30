// The one same-origin check for mutating proxy routes (Story 66.2, AC6).

import { appOrigin, isHostedMode } from "./mode";

/** `host[:port]` in canonical form, or `null` if it cannot be read. */
function canonicalHost(protocol: string, host: string): string | null {
  try {
    return new URL(`${protocol}//${host.trim()}`).host;
  } catch {
    return null;
  }
}

/**
 * Hosted mode compares `Origin` with the configured public origin and nothing
 * else: `Host`, `X-Forwarded-Host` and the request URL are all client-supplied.
 * It demands proof of same origin and refuses everything if the public origin
 * is not configured.
 *
 * Self-host has no configured origin and keeps its earlier rule: `Origin` must
 * name the host the request was sent to, and a non-browser client that sends
 * neither header is allowed.
 */
export function isSameOrigin(request: Request, hosted: boolean): boolean {
  const site = request.headers.get("sec-fetch-site");
  if (site !== null && site !== "same-origin") return false;
  const origin = request.headers.get("origin");

  if (hosted) {
    let expected: string;
    try {
      expected = appOrigin();
    } catch {
      return false;
    }
    // An exact match: browsers send `Origin` in canonical form.
    return origin === null ? site === "same-origin" : origin === expected;
  }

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

export function crossOriginForbidden(): Response {
  return Response.json(
    { error: "cross_origin_forbidden", message: "Cross-origin requests are not allowed." },
    { status: 403, headers: { "Cache-Control": "no-store" } },
  );
}

/**
 * Call first in every mutating route handler, before the body is read. Hosted
 * mode demands proof of same origin; self-host handlers keep their behaviour.
 */
export function refuseCrossOrigin(request: Request): Response | null {
  if (!isHostedMode()) return null;
  return isSameOrigin(request, true) ? null : crossOriginForbidden();
}
