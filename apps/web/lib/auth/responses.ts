// Small helpers shared by the sign-in route handlers (Story 66.2).

import { NextResponse } from "next/server";

import { PROJECT_COOKIE } from "@/lib/projects";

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

/** A selection made under one identity or organization never carries over. */
export function dropProjectCookie(response: NextResponse): NextResponse {
  response.headers.append(
    "Set-Cookie",
    `${PROJECT_COOKIE}=; Path=/; Max-Age=0; HttpOnly; SameSite=Lax`,
  );
  return response;
}
