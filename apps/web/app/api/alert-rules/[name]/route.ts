// PATCH /v1/alert-rules/:name for hosted browsers, which hold no credential
// (Story 66.2). Self-host keeps calling the API as before, so this route does
// not exist there.

import { isHostedMode } from "@/lib/auth/mode";
import { refuseCrossOrigin } from "@/lib/auth/same-origin";
import { apiFetch } from "@/lib/auth/upstream";

export async function PATCH(request: Request, { params }: { params: Promise<{ name: string }> }) {
  if (!isHostedMode()) return new Response("Not Found", { status: 404 });
  const refused = refuseCrossOrigin(request);
  if (refused) return refused;
  const { name } = await params;
  const body = await request.text();
  const upstream = await apiFetch(`/v1/alert-rules/${encodeURIComponent(name)}`, {
    method: "PATCH",
    json: true,
    body,
  });
  return new Response(await upstream.text(), {
    status: upstream.status === 204 ? 200 : upstream.status,
    headers: { "Content-Type": "application/json", "Cache-Control": "no-store" },
  });
}
