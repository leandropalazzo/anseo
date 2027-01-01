// Re-authenticate through AuthKit with the chosen organization (Story 66.2).

import { organizationsOf } from "@/lib/auth/memberships";
import { appOrigin, isHostedMode } from "@/lib/auth/mode";
import { safeReturnPath } from "@/lib/auth/paths";
import { dropProjectCookie, notFoundResponse, redirectTo } from "@/lib/auth/responses";
import { refuseCrossOrigin } from "@/lib/auth/same-origin";

export async function POST(request: Request) {
  if (!isHostedMode()) return notFoundResponse();
  const refused = refuseCrossOrigin(request);
  if (refused) return refused;

  const { getSignInUrl, withAuth } = await import("@workos-inc/authkit-nextjs");
  const { user } = await withAuth();
  if (!user) return redirectTo(new URL("/login", appOrigin()));

  const form = await request.formData();
  const organizationId = String(form.get("organizationId") ?? "");
  const returnTo = safeReturnPath(String(form.get("returnTo") ?? ""));

  // Only an organization this user belongs to is offered to AuthKit.
  let member = false;
  try {
    member = (await organizationsOf(user.id)).some(({ id }) => id === organizationId);
  } catch {
    member = false;
  }
  if (!member) return redirectTo(new URL("/select-organization?error=1", appOrigin()));

  const url = await getSignInUrl({ organizationId, returnTo, loginHint: user.email });
  // The previous organization's project must never be sent to the new one.
  return dropProjectCookie(redirectTo(url));
}
