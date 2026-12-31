// Start AuthKit sign-in (Story 66.2).

import { probeProjects } from "@/lib/auth/api-probe";
import { appOrigin, isHostedMode } from "@/lib/auth/mode";
import { safeReturnPath } from "@/lib/auth/paths";
import { notFoundResponse, redirectTo } from "@/lib/auth/responses";

export const dynamic = "force-dynamic";

export async function GET(request: Request) {
  if (!isHostedMode()) return notFoundResponse();
  const returnTo = safeReturnPath(new URL(request.url).searchParams.get("returnTo"));
  const { getSignInUrl, withAuth } = await import("@workos-inc/authkit-nextjs");

  // A signed-in user the API does not know must not be sent back to a page that
  // will be refused again: that would loop. A refused token is the proxy's to
  // renew, and it stops on `/sign-in-again` if that fails.
  const session = await withAuth();
  if (session.user && session.accessToken) {
    const probe = await probeProjects(session.accessToken);
    const next =
      probe.kind === "unmapped"
        ? "/no-workspace"
        : probe.kind === "select_organization"
          ? `/select-organization?returnTo=${encodeURIComponent(returnTo)}`
          : returnTo;
    return redirectTo(new URL(next, appOrigin()), 307);
  }

  return redirectTo(await getSignInUrl({ returnTo }), 307);
}
