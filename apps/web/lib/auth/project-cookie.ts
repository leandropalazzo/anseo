// The attributes of the cookies this app writes itself: the selected-project
// cookie, and the session cookie when it is expired outside AuthKit. A cookie
// is cleared with the attributes it was set with, `Secure` included.

import { isHostedMode } from "@/lib/auth/mode";
import { PROJECT_COOKIE, PROJECT_COOKIE_MAX_AGE } from "@/lib/projects";

/** The part of a request the `Secure` decision reads. */
type Protocol = { nextUrl: { protocol: string } };

/**
 * Whether cookies carry `Secure`. Hosted mode on https: the request itself, or
 * the registered redirect URI when TLS ends at a proxy in front of the server.
 * Self-host is unchanged (it is often served over plain http), and so is a
 * hosted server on a local http origin, where a `Secure` cookie would be dropped.
 */
export function secureCookies(request?: Protocol): boolean {
  return (
    isHostedMode() &&
    (request?.nextUrl.protocol === "https:" ||
      (process.env.NEXT_PUBLIC_WORKOS_REDIRECT_URI ?? "").startsWith("https:"))
  );
}

function attributes(request: Protocol | undefined, maxAge: number) {
  return {
    path: "/",
    httpOnly: true,
    sameSite: "lax" as const,
    maxAge,
    ...(secureCookies(request) ? { secure: true } : {}),
  };
}

/** The selected-project cookie, as route handlers set it. */
export const projectCookieOptions = (request?: Protocol) => attributes(request, PROJECT_COOKIE_MAX_AGE);

/** The same cookie, expired. */
export const expiredProjectCookieOptions = (request?: Protocol) => attributes(request, 0);

/** The AuthKit session cookie, expired, with the attributes AuthKit sets it with. */
export function expiredSessionCookieOptions(request?: Protocol) {
  return { ...attributes(request, 0), domain: process.env.WORKOS_COOKIE_DOMAIN || undefined };
}

/** A `Set-Cookie` line that expires the selected-project cookie. */
export function expiredProjectCookieLine(request?: Protocol): string {
  const secure = secureCookies(request) ? "; Secure" : "";
  return `${PROJECT_COOKIE}=; Path=/; Max-Age=0; HttpOnly; SameSite=Lax${secure}`;
}
