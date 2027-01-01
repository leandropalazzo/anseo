// Server-side proxy for POST /v1/schedules/{id}/run (manual "run now").
// Runs on the Next server so the X-Anseo-API-Key header can be attached from
// server env; the browser never sees the operator key.

import { NextResponse } from "next/server";
import type { NextRequest } from "next/server";
import { refuseCrossOrigin } from "@/lib/auth/same-origin";
import { apiFetch } from "@/lib/auth/upstream";

export async function POST(
  req: NextRequest,
  ctx: { params: Promise<{ id: string }> },
) {
  const refused = refuseCrossOrigin(req);
  if (refused) return refused;
  const { id } = await ctx.params;
  const r = await apiFetch(`/v1/schedules/${encodeURIComponent(id)}/run`, { method: "POST" });
  const out = await r.text();
  return new NextResponse(out, {
    status: r.status === 204 ? 200 : r.status,
    headers: { "Content-Type": "application/json" },
  });
}
