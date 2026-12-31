// Server-side proxy for PATCH /v1/recommendations/:id/state so the operator
// API key is attached from server env (client-triggered lifecycle actions:
// snooze / mark-acted / dismiss).

import { NextResponse } from "next/server";
import type { NextRequest } from "next/server";
import { refuseCrossOrigin } from "@/lib/auth/same-origin";
import { apiFetch } from "@/lib/auth/upstream";

export async function PATCH(
  req: NextRequest,
  ctx: { params: Promise<{ id: string }> },
) {
  const refused = refuseCrossOrigin(req);
  if (refused) return refused;
  const { id } = await ctx.params;
  const body = await req.text();
  const r = await apiFetch(`/v1/recommendations/${encodeURIComponent(id)}/state`, { method: "PATCH", json: true, body });
  const out = await r.text();
  return new NextResponse(out, {
    status: r.status === 204 ? 200 : r.status,
    headers: { "Content-Type": "application/json" },
  });
}
