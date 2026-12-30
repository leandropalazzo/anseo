// Server-side proxy for POST /v1/setup/brand/suggest-competitors. Runs on the
// Next server so the X-Anseo-API-Key header can be attached from server env.

import { NextResponse } from "next/server";
import type { NextRequest } from "next/server";
import { refuseCrossOrigin } from "@/lib/auth/same-origin";
import { apiFetch } from "@/lib/auth/upstream";

export async function POST(req: NextRequest) {
  const refused = refuseCrossOrigin(req);
  if (refused) return refused;
  const body = await req.text();
  const r = await apiFetch(`/v1/setup/brand/suggest-competitors`, { method: "POST", json: true, body });
  const out = await r.text();
  return new NextResponse(out, {
    status: r.status === 204 ? 200 : r.status,
    headers: { "Content-Type": "application/json" },
  });
}
