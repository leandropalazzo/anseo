// AuthKit's redirect URI (Story 66.2). AuthKit exchanges the code and seals the
// session; the saved return path is then checked before it is followed.
//
// The query string holds the WorkOS `code` and `state`. Nothing here logs the
// request address or puts it in a response, and AuthKit's own failure log names
// the path and whether each parameter was present, never its value.

import type { NextRequest } from "next/server";
import { NextResponse } from "next/server";

import { appOrigin, isHostedMode } from "@/lib/auth/mode";
import { safeReturnPath } from "@/lib/auth/paths";
import { dropProjectCookie, notFoundResponse, withoutReferrer } from "@/lib/auth/responses";

export const dynamic = "force-dynamic";

export async function GET(request: NextRequest) {
  if (!isHostedMode()) return notFoundResponse();
  const { handleAuth } = await import("@workos-inc/authkit-nextjs");
  const origin = appOrigin();
  const response = await handleAuth({ returnPathname: "/", baseURL: origin })(request);

  const location = response.headers.get("location");
  if (!location) return withoutReferrer(response);

  const target = new URL(location, origin);
  const path = safeReturnPath(`${target.pathname}${target.search}`);
  const landed = new NextResponse(null, { status: response.status, headers: response.headers });
  landed.headers.set("location", new URL(path, origin).toString());
  // A new sign-in may be another user or organization.
  return withoutReferrer(dropProjectCookie(landed));
}
