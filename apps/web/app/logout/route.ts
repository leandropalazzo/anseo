// Sign out (Story 66.2). POST only, from this origin: there is deliberately no
// GET handler, so a link or an image cannot end a session.

import { getURLFromRedirectError } from "next/dist/client/components/redirect";

import { appOrigin, isHostedMode } from "@/lib/auth/mode";
import { dropProjectCookie, notFoundResponse, redirectTo } from "@/lib/auth/responses";
import { refuseCrossOrigin } from "@/lib/auth/same-origin";

export async function POST(request: Request) {
  if (!isHostedMode()) return notFoundResponse();
  const refused = refuseCrossOrigin(request);
  if (refused) return refused;

  const { signOut } = await import("@workos-inc/authkit-nextjs");
  try {
    await signOut({ returnTo: appOrigin() });
  } catch (error) {
    // `signOut` redirects by throwing. Answer 303 so the browser does not
    // repeat the POST against WorkOS.
    const url = getURLFromRedirectError(error as Parameters<typeof getURLFromRedirectError>[0]);
    if (!url) throw error;
    return dropProjectCookie(redirectTo(new URL(url, appOrigin())));
  }
  return dropProjectCookie(redirectTo(new URL("/", appOrigin())));
}
