// Server-side proxy for POST /v1/setup/api-keys/{provider}/revoke. See the
// sibling route.ts for why client mutations are proxied server-side.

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
  const r = await apiFetch(`/v1/setup/api-keys/${encodeURIComponent(provider)}/revoke`, { method: "POST" });
  if (r.status === 204) {
    return new NextResponse(null, { status: 204 });
  }
  const out = await r.text();
  return new NextResponse(out || "{}", {
    status: r.status === 204 ? 200 : r.status,
    headers: { "Content-Type": "application/json" },
  });
}
