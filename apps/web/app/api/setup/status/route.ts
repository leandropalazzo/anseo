// Server-side proxy for GET /v1/setup/status. Client components (e.g. the
// Settings → Providers key manager) cannot attach the server-only
// X-Anseo-API-Key header, so they call this same-origin route instead and
// we forward to the backend with the key read from server env.

import { NextResponse } from "next/server";
import { apiFetch } from "@/lib/auth/upstream";

export async function GET() {
  const r = await apiFetch(`/v1/setup/status`);
  const body = await r.text();
  return new NextResponse(body, {
    status: r.status === 204 ? 200 : r.status,
    headers: { "Content-Type": "application/json" },
  });
}
