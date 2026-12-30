// Server-side proxy for POST /v1/recommendations/generate so the operator API
// key is attached from server env (client-triggered "Generate" button).

import { NextResponse } from "next/server";
import { refuseCrossOrigin } from "@/lib/auth/same-origin";
import { apiFetch } from "@/lib/auth/upstream";

export async function POST(request: Request) {
  const refused = refuseCrossOrigin(request);
  if (refused) return refused;
  const r = await apiFetch(`/v1/recommendations/generate`, { method: "POST", json: true, body: "{}" });
  const out = await r.text();
  return new NextResponse(out, {
    status: r.status === 204 ? 200 : r.status,
    headers: { "Content-Type": "application/json" },
  });
}
