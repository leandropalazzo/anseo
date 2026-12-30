// Server-side proxy for POST /v1/crawlers/ingest. Runs on the Next server so
// the X-Anseo-API-Key header is attached from server env. Powers the
// "Connect a source" paste-logs flow on /crawlers (Epic 31/33 parity).

import { NextResponse } from "next/server";
import type { NextRequest } from "next/server";
import { refuseSelfHostOnly } from "@/lib/auth/hosted-closed";
import { refuseCrossOrigin } from "@/lib/auth/same-origin";
import { apiFetch } from "@/lib/auth/upstream";

export async function POST(req: NextRequest) {
  const refused = refuseCrossOrigin(req);
  if (refused) return refused;
  const closed = refuseSelfHostOnly();
  if (closed) return closed;
  const body = await req.text();
  const r = await apiFetch(`/v1/crawlers/ingest`, { method: "POST", json: true, body });
  const out = await r.text();
  return new NextResponse(out, {
    status: r.status === 204 ? 200 : r.status,
    headers: { "Content-Type": "application/json" },
  });
}
