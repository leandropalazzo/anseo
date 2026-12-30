// The selected-project cookie, as route handlers set it.

import type { NextRequest } from "next/server";

import { isHostedMode } from "@/lib/auth/mode";
import { PROJECT_COOKIE_MAX_AGE } from "@/lib/projects";

export function projectCookieOptions(request: NextRequest) {
  // Self-host is unchanged; it is often served over plain http.
  const secure =
    isHostedMode() &&
    (request.nextUrl.protocol === "https:" ||
      (process.env.NEXT_PUBLIC_WORKOS_REDIRECT_URI ?? "").startsWith("https:"));
  return {
    path: "/",
    httpOnly: true,
    sameSite: "lax" as const,
    maxAge: PROJECT_COOKIE_MAX_AGE,
    ...(secure ? { secure: true } : {}),
  };
}
