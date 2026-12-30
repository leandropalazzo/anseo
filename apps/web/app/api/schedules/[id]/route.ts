// Server-side proxy for PUT/DELETE /v1/schedules/{id} (pause/resume + delete).
// Runs on the Next server so the X-Anseo-API-Key header can be attached from
// server env; the browser never sees the operator key.

import { NextResponse } from "next/server";
import type { NextRequest } from "next/server";
import { refuseCrossOrigin } from "@/lib/auth/same-origin";
import { apiFetch } from "@/lib/auth/upstream";

export async function PUT(
  req: NextRequest,
  ctx: { params: Promise<{ id: string }> },
) {
  const refused = refuseCrossOrigin(req);
  if (refused) return refused;
  const { id } = await ctx.params;
  const body = await req.text();
  const r = await apiFetch(`/v1/schedules/${encodeURIComponent(id)}`, { method: "PUT", json: true, body });
  const out = await r.text();
  return new NextResponse(out, {
    status: r.status === 204 ? 200 : r.status,
    headers: { "Content-Type": "application/json" },
  });
}

export async function DELETE(
  req: NextRequest,
  ctx: { params: Promise<{ id: string }> },
) {
  const refused = refuseCrossOrigin(req);
  if (refused) return refused;
  const { id } = await ctx.params;
  const r = await apiFetch(`/v1/schedules/${encodeURIComponent(id)}`, { method: "DELETE" });
  if (r.status === 204) {
    return new NextResponse(null, { status: 204 });
  }
  const out = await r.text();
  return new NextResponse(out, {
    status: r.status === 204 ? 200 : r.status,
    headers: { "Content-Type": "application/json" },
  });
}
