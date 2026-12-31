// POST /v1/billing/portal for the hosted billing screen (Story 66.7).

import { refuseCrossOrigin } from "@/lib/auth/same-origin";
import { refuseWithoutUserSession, relay } from "@/lib/settings/bff";

export async function POST(request: Request) {
  const refused = refuseWithoutUserSession(request) ?? refuseCrossOrigin(request);
  if (refused) return refused;
  // The API takes no options here; nothing the browser sent is forwarded.
  return relay("/v1/billing/portal", { method: "POST", json: true, body: "{}" });
}
