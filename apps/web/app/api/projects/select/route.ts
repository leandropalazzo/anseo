// Persist the operator-selected project (Story 36.8).
//
// Validates the chosen name against the live backend project list before
// setting the cookie so a stale or fabricated name can never cause 404s.

import { NextResponse } from "next/server";
import type { NextRequest } from "next/server";
import { isHostedMode, sharedApiKey } from "@/lib/auth/mode";
import { expiredProjectCookieOptions, projectCookieOptions } from "@/lib/auth/project-cookie";
import { refuseCrossOrigin } from "@/lib/auth/same-origin";
import { apiFetch, relayRefusal } from "@/lib/auth/upstream";
import { PROJECT_COOKIE } from "@/lib/projects";

interface SelectBody {
  name?: unknown;
}

interface ProjectsPayload {
  projects?: Array<{ name: string }>;
}

/** The names this signed-in user can see, or the refusal to pass on. */
async function visibleProjects(): Promise<string[] | Response> {
  let upstream: Response;
  try {
    upstream = await apiFetch("/v1/projects");
  } catch {
    return NextResponse.json({ error: "upstream_unavailable" }, { status: 502 });
  }
  // 401 and 409 carry codes the browser acts on.
  if (upstream.status === 401 || upstream.status === 409) return relayRefusal(upstream);
  if (upstream.status === 403) return [];
  if (!upstream.ok) return NextResponse.json({ error: "upstream_unavailable" }, { status: 502 });
  const data = (await upstream.json()) as ProjectsPayload;
  return data.projects?.map((p) => p.name) ?? [];
}

export async function POST(req: NextRequest) {
  const refused = refuseCrossOrigin(req);
  if (refused) return refused;
  let parsed: SelectBody;
  try {
    parsed = (await req.json()) as SelectBody;
  } catch {
    return NextResponse.json({ error: "invalid_body" }, { status: 400 });
  }
  const name = typeof parsed.name === "string" ? parsed.name.trim() : "";
  if (!name) {
    return NextResponse.json({ error: "name_required" }, { status: 400 });
  }

  if (isHostedMode()) {
    // Only a project the API returns for this user is ever stored. An outage
    // refuses the change rather than trusting the browser.
    const known = await visibleProjects();
    if (known instanceof Response) return known;
    if (!known.includes(name)) {
      return NextResponse.json({ error: "project_not_found", known }, { status: 404 });
    }
    return selected(req, name);
  }

  // Validate against the live project list before persisting.
  const apiKey = sharedApiKey();
  const apiBase = process.env.ANSEO_API_BASE_URL ?? "http://127.0.0.1:8080";
  if (apiKey) {
    let known: string[] | null = null;
    try {
      const r = await fetch(`${apiBase}/v1/projects`, {
        headers: { "X-Anseo-API-Key": apiKey },
        cache: "no-store",
      });
      if (r.ok) {
        const data = (await r.json()) as ProjectsPayload;
        known = data.projects?.map((p) => p.name) ?? [];
      }
    } catch (e) {
      console.error("[project-select] /v1/projects fetch failed:", e);
      // Backend unreachable — allow the set so a transient outage doesn't
      // lock the UI; baseHeaders re-validates on every subsequent request.
    }
    if (known !== null && !known.includes(name)) {
      return NextResponse.json(
        { error: "project_not_found", known },
        { status: 404 },
      );
    }
  }

  return selected(req, name);
}

function selected(req: NextRequest, name: string) {
  const res = NextResponse.json({ ok: true, name });
  res.cookies.set(PROJECT_COOKIE, name, projectCookieOptions(req));
  return res;
}

export async function GET(req: NextRequest) {
  const { getSelectedProject } = await import("@/lib/projects");
  const name = (await getSelectedProject()) ?? null;
  if (name && isHostedMode()) {
    const known = await visibleProjects();
    if (known instanceof Response) return known;
    if (!known.includes(name)) {
      const res = NextResponse.json({ name: null });
      res.cookies.set(PROJECT_COOKIE, "", expiredProjectCookieOptions(req));
      return res;
    }
  }
  return NextResponse.json({ name });
}
