// Server-side proxy for POST /v1/projects/:id/archive (Story 36.8 / 36.3).
// Settings calls this same-origin route so the server-only API key is attached.

import { NextResponse } from "next/server";
import { refuseCrossOrigin } from "@/lib/auth/same-origin";
import { apiFetch } from "@/lib/auth/upstream";

export async function POST(
  req: Request,
  { params }: { params: Promise<{ id: string }> },
) {
  const refused = refuseCrossOrigin(req);
  if (refused) return refused;
  const { id } = await params;
  const r = await apiFetch(`/v1/projects/${encodeURIComponent(id)}/archive`, { method: "POST" });
  const out = await r.text();
  // Next.js 16 does not allow Response status 204 — map it to 200.
  const status = r.status === 204 ? 200 : r.status;
  return new NextResponse(out || "{}", {
    status,
    headers: { "Content-Type": "application/json" },
  });
}
