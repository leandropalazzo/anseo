// POST /v1/billing/credit-packs/checkout for the hosted billing screen
// (Story 66.7).

import { refuseCrossOrigin } from "@/lib/auth/same-origin";
import { refuseWithoutUserSession, relay } from "@/lib/settings/bff";

export async function POST(request: Request) {
  const refused = refuseWithoutUserSession(request) ?? refuseCrossOrigin(request);
  if (refused) return refused;
  return relay("/v1/billing/credit-packs/checkout", {
    method: "POST",
    json: true,
    body: await request.text(),
  });
}
