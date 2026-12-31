// Small helpers shared by the sign-in route handlers (Story 66.2).

import { NextResponse } from "next/server";

import { expiredProjectCookieLine } from "./project-cookie";

/** Self-host has no sign-in routes. */
export function notFoundResponse(): Response {
  return new Response("Not Found", { status: 404 });
}

/**
 * A redirect that is never cached. `303` by default, so a form POST is followed
 * with a GET.
 */
export function redirectTo(url: string | URL, status: 303 | 307 = 303): NextResponse {
  const response = NextResponse.redirect(url, status);
  response.headers.set("Cache-Control", "no-store");
  return response;
}

/**
 * `/callback` and `/invite` carry a credential in the query string (the WorkOS
 * `code` and `state`, the invitation token). Whatever they answer, the browser
 * must not pass that address on as a `Referer`.
 */
export function withoutReferrer<T extends Response>(response: T): T {
  response.headers.set("Referrer-Policy", "no-referrer");
  return response;
}

/** A selection made under one identity or organization never carries over. */
export function dropProjectCookie(response: NextResponse): NextResponse {
  response.headers.append("Set-Cookie", expiredProjectCookieLine());
  return response;
}
