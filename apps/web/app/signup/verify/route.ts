// Sign-up starts here, and only after Siteverify confirms the Turnstile token
// (Story 66.2, AC7).

import { appOrigin, isHostedMode } from "@/lib/auth/mode";
import { notFoundResponse, redirectTo } from "@/lib/auth/responses";
import { refuseCrossOrigin } from "@/lib/auth/same-origin";
import { verifyTurnstile } from "@/lib/auth/turnstile";

export async function POST(request: Request) {
  if (!isHostedMode()) return notFoundResponse();
  const refused = refuseCrossOrigin(request);
  if (refused) return refused;

  let token: unknown = null;
  try {
    token = (await request.formData()).get("cf-turnstile-response");
  } catch {
    // Not a form submission: treated as a missing token.
  }
  if (!(await verifyTurnstile(token))) {
    return redirectTo(new URL("/signup?error=verification", appOrigin()));
  }

  const { getSignUpUrl } = await import("@workos-inc/authkit-nextjs");
  return redirectTo(await getSignUpUrl());
}
