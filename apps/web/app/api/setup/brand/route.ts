// Server-side proxy for GET/PUT /v1/setup/brand (DB-authoritative brand
// config). Client components cannot attach the server-only X-Anseo-API-Key
// header, so they call this same-origin route and we forward to the backend.

import { NextResponse } from "next/server";
import type { NextRequest } from "next/server";
import { isHostedMode } from "@/lib/auth/mode";
import { projectCookieOptions } from "@/lib/auth/project-cookie";
import { refuseCrossOrigin } from "@/lib/auth/same-origin";
import { apiFetch } from "@/lib/auth/upstream";
import { PROJECT_COOKIE } from "@/lib/projects";

export async function GET() {
  const r = await apiFetch(`/v1/setup/brand`);
  const body = await r.text();
  return new NextResponse(body, {
    status: r.status === 204 ? 200 : r.status,
    headers: { "Content-Type": "application/json" },
  });
}

export async function PUT(req: NextRequest) {
  const refused = refuseCrossOrigin(req);
  if (refused) return refused;
  const body = await req.text();
  const r = await apiFetch(`/v1/setup/brand`, { method: "PUT", json: true, body });
  const out = await r.text();
  const response = new NextResponse(out, {
    status: r.status === 204 ? 200 : r.status,
    headers: { "Content-Type": "application/json" },
  });
  if (isHostedMode() && r.ok) followRename(req, response, out);
  return response;
}

/**
 * The brand name is the project's name, and the edit applied to the selected
 * project. Keep the cookie naming it, or the next page picks another project.
 */
function followRename(req: NextRequest, response: NextResponse, body: string) {
  const selected = req.cookies.get(PROJECT_COOKIE)?.value;
  if (!selected) return;
  let name: unknown;
  try {
    name = (JSON.parse(body) as { name?: unknown }).name;
  } catch {
    return;
  }
  if (typeof name === "string" && name && name !== selected) {
    response.cookies.set(PROJECT_COOKIE, name, projectCookieOptions(req));
  }
}
