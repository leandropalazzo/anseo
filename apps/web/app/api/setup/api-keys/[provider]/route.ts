// Server-side proxy for POST /v1/setup/api-keys/{provider} (store a provider
// key). Runs on the Next server so the X-Anseo-API-Key header can be
// attached from server env; the browser never sees the operator key.

import { NextResponse } from "next/server";
import type { NextRequest } from "next/server";
import { refuseSelfHostOnly } from "@/lib/auth/hosted-closed";
import { refuseCrossOrigin } from "@/lib/auth/same-origin";
import { apiFetch } from "@/lib/auth/upstream";

export async function POST(
  req: NextRequest,
  ctx: { params: Promise<{ provider: string }> },
) {
  const refused = refuseCrossOrigin(req);
  if (refused) return refused;
  const closed = refuseSelfHostOnly();
  if (closed) return closed;
  const { provider } = await ctx.params;
  const body = await req.text();
  const r = await apiFetch(`/v1/setup/api-keys/${encodeURIComponent(provider)}`, { method: "POST", json: true, body });
  const out = await r.text();
  return new NextResponse(out, {
    status: r.status === 204 ? 200 : r.status,
    headers: { "Content-Type": "application/json" },
  });
}
