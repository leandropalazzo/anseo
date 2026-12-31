// POST /v1/billing/checkout for the hosted billing screen (Story 66.7).
//
// The browser chooses the plan and interval only. Where Stripe sends the user
// afterwards is set here from the configured public origin, so a page cannot
// ask for a return to another site.

import { appOrigin } from "@/lib/auth/mode";
import { refuseCrossOrigin } from "@/lib/auth/same-origin";
import { refusal, refuseWithoutUserSession, relay } from "@/lib/settings/bff";

export async function POST(request: Request) {
  const refused = refuseWithoutUserSession(request) ?? refuseCrossOrigin(request);
  if (refused) return refused;

  let chosen: { plan?: unknown; interval?: unknown } | null = null;
  try {
    const parsed: unknown = JSON.parse(await request.text());
    if (parsed && typeof parsed === "object") chosen = parsed as { plan?: unknown; interval?: unknown };
  } catch {
    /* refused below */
  }
  if (!chosen) return refusal(400, "invalid_request", "Expected a plan and a billing interval.");

  const returnTo = (outcome: string) => `${appOrigin()}/settings?section=billing&checkout=${outcome}`;
  return relay("/v1/billing/checkout", {
    method: "POST",
    json: true,
    body: JSON.stringify({
      plan: chosen.plan,
      interval: chosen.interval,
      success_url: returnTo("success"),
      cancel_url: returnTo("cancelled"),
    }),
  });
}
