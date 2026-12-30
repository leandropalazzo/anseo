// Server-side proxy for GET /v1/serve/status (Story 37.1 supervisor health).
// Client components (the topbar deployment indicator, the Deployment settings
// section) cannot attach the server-only X-OpenGEO-API-Key header, so they call
// this same-origin route and we forward to the backend. (Story 46.3.)

import { NextResponse } from "next/server";
import { apiFetch } from "@/lib/auth/upstream";

export async function GET() {
  const r = await apiFetch(`/v1/serve/status`);
  const body = await r.text();
  return new NextResponse(body, {
    status: r.status === 204 ? 200 : r.status,
    headers: { "Content-Type": "application/json" },
  });
}
