// AuthKit's redirect URI (Story 66.2). AuthKit exchanges the code and seals the
// session; the saved return path is then checked before it is followed.

import type { NextRequest } from "next/server";
import { NextResponse } from "next/server";

import { appOrigin, isHostedMode } from "@/lib/auth/mode";
import { safeReturnPath } from "@/lib/auth/paths";
import { dropProjectCookie, notFoundResponse } from "@/lib/auth/responses";

export const dynamic = "force-dynamic";

export async function GET(request: NextRequest) {
  if (!isHostedMode()) return notFoundResponse();
  const { handleAuth } = await import("@workos-inc/authkit-nextjs");
  const origin = appOrigin();
  const response = await handleAuth({ returnPathname: "/", baseURL: origin })(request);

  const location = response.headers.get("location");
  if (!location) return response;

  const target = new URL(location, origin);
  const path = safeReturnPath(`${target.pathname}${target.search}`);
  const landed = new NextResponse(null, { status: response.status, headers: response.headers });
  landed.headers.set("location", new URL(path, origin).toString());
  // A new sign-in may be another user or organization.
  return dropProjectCookie(landed);
}
