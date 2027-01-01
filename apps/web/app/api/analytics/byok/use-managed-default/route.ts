// POST /v1/analytics/byok/use-managed-default for the hosted analytics model
// keys screen (Story 66.7).

import { refuseCrossOrigin } from "@/lib/auth/same-origin";
import { refuseWithoutUserSession, relay } from "@/lib/settings/bff";

export async function POST(request: Request) {
  const refused = refuseWithoutUserSession(request) ?? refuseCrossOrigin(request);
  if (refused) return refused;
  return relay("/v1/analytics/byok/use-managed-default", { method: "POST" });
}
