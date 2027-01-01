// GET, POST and DELETE /v1/analytics/byok for the hosted analytics model keys
// screen (Story 66.7). The POST body holds a model-provider secret: it is
// passed on unread and never logged.

import { refuseCrossOrigin } from "@/lib/auth/same-origin";
import { refuseWithoutUserSession, relay } from "@/lib/settings/bff";

const PATH = "/v1/analytics/byok";

export async function GET(request: Request) {
  const refused = refuseWithoutUserSession(request);
  if (refused) return refused;
  return relay(PATH);
}

export async function POST(request: Request) {
  const refused = refuseWithoutUserSession(request) ?? refuseCrossOrigin(request);
  if (refused) return refused;
  return relay(PATH, { method: "POST", json: true, body: await request.text() });
}

export async function DELETE(request: Request) {
  const refused = refuseWithoutUserSession(request) ?? refuseCrossOrigin(request);
  if (refused) return refused;
  return relay(PATH, { method: "DELETE" });
}
