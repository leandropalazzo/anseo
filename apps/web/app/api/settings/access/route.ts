// The signed-in user's organization role, for the hosted settings screens
// (Story 66.7). It comes from the session's access token and only decides
// which controls the screens show; the API checks every request against the
// membership it stores. Hosted only.

import { isHostedMode } from "@/lib/auth/mode";
import { isRole } from "@/lib/settings/access";
import { refusal } from "@/lib/settings/bff";

export async function GET() {
  if (!isHostedMode()) return new Response("Not Found", { status: 404 });
  const { withAuth } = await import("@workos-inc/authkit-nextjs");
  const session = await withAuth();
  if (!session.user) return refusal(401, "unauthenticated", "Sign in to continue.");
  return Response.json(
    { role: isRole(session.role) ? session.role : null },
    { headers: { "Cache-Control": "no-store" } },
  );
}
