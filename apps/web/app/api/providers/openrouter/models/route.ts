// Server-side proxy for GET /v1/providers/openrouter/models — the live
// OpenRouter model catalog used to populate the create-schedule model
// dropdown. Client components can't attach the server-only API key header,
// so they call this same-origin route.

import { NextResponse } from "next/server";
import { apiFetch } from "@/lib/auth/upstream";

export async function GET() {
  const r = await apiFetch(`/v1/providers/openrouter/models`, { revalidate: 3600 });
  const body = await r.text();
  return new NextResponse(body, {
    status: r.status === 204 ? 200 : r.status,
    headers: { "Content-Type": "application/json" },
  });
}
