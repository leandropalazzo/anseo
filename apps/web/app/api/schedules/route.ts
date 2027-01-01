// Server-side proxy for GET/POST /v1/schedules (list + create). Client
// components cannot attach the server-only X-Anseo-API-Key header, so they
// call this same-origin route and we forward to the backend.

import { NextResponse } from "next/server";
import type { NextRequest } from "next/server";
import { refuseCrossOrigin } from "@/lib/auth/same-origin";
import { apiFetch } from "@/lib/auth/upstream";

export async function GET() {
  const r = await apiFetch(`/v1/schedules`);
  const body = await r.text();
  return new NextResponse(body, {
    status: r.status === 204 ? 200 : r.status,
    headers: { "Content-Type": "application/json" },
  });
}

export async function POST(req: NextRequest) {
  const refused = refuseCrossOrigin(req);
  if (refused) return refused;
  const body = await req.text();
  const r = await apiFetch(`/v1/schedules`, { method: "POST", json: true, body });
  const out = await r.text();
  return new NextResponse(out, {
    status: r.status === 204 ? 200 : r.status,
    headers: { "Content-Type": "application/json" },
  });
}
