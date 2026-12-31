// GET /v1/billing/credits for the hosted billing screen (Story 66.7).

import { refuseWithoutUserSession, relay } from "@/lib/settings/bff";

export async function GET(request: Request) {
  const refused = refuseWithoutUserSession(request);
  if (refused) return refused;
  return relay("/v1/billing/credits");
}
