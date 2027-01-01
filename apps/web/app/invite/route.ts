// An invitation link: sign in carrying the invitation (Story 66.2). Accepting
// it is WorkOS's job; nothing is provisioned here.
//
// The invitation token in the query string goes to AuthKit and nowhere else:
// it is never logged, and a failure names the path only.

import { appOrigin, isHostedMode } from "@/lib/auth/mode";
import { notFoundResponse, redirectTo, withoutReferrer } from "@/lib/auth/responses";

export const dynamic = "force-dynamic";

export async function GET(request: Request) {
  if (!isHostedMode()) return notFoundResponse();
  const invitation = new URL(request.url).searchParams.get("invitation_token");
  if (!invitation) return withoutReferrer(redirectTo(new URL("/login", appOrigin()), 307));

  const { getSignInUrl } = await import("@workos-inc/authkit-nextjs");
  const url = new URL(await getSignInUrl());
  url.searchParams.set("invitation_token", invitation);
  return withoutReferrer(redirectTo(url, 307));
}
