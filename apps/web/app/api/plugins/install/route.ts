// Story 41.3 — server-side proxy for POST /v1/plugins/install so the operator
// API key is attached from server env (client-triggered Install button). The
// browser must never call the API directly: it has no key and the API base URL
// is a server-internal address.

import { NextResponse } from "next/server";
import { refuseSelfHostOnly } from "@/lib/auth/hosted-closed";
import { refuseCrossOrigin } from "@/lib/auth/same-origin";
import { apiFetch } from "@/lib/auth/upstream";

export async function POST(req: Request) {
  const refused = refuseCrossOrigin(req);
  if (refused) return refused;
  const closed = refuseSelfHostOnly();
  if (closed) return closed;
  const body = await req.text();
  const r = await apiFetch(`/v1/plugins/install`, { method: "POST", json: true, body });
  const out = await r.text();
  return new NextResponse(out, {
    status: r.status === 204 ? 200 : r.status,
    headers: { "Content-Type": "application/json" },
  });
}
