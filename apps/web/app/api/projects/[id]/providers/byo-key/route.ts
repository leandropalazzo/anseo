// GET, POST and DELETE /v1/projects/:project_id/providers/byo-key for the
// hosted project provider keys screen (Story 66.7). The POST body holds a
// provider secret: it is passed on unread and never logged.
//
// The segment is `[id]` because `app/api/projects/[id]` already exists and
// Next.js allows one parameter name per path position.

import { refuseCrossOrigin } from "@/lib/auth/same-origin";
import { providerKeysPath, refusal, refuseWithoutUserSession, relay } from "@/lib/settings/bff";

type Context = { params: Promise<{ id: string }> };

/**
 * The upstream path, or the refusal for an id that is not a project id. The id
 * arrives as the project list gives it (a ULID) and leaves as the UUID the API
 * route reads.
 */
async function target({ params }: Context): Promise<string | Response> {
  const { id } = await params;
  return providerKeysPath(id) ?? refusal(404, "project_not_found", "Project not found.");
}

export async function GET(request: Request, context: Context) {
  const refused = refuseWithoutUserSession(request);
  if (refused) return refused;
  const path = await target(context);
  return path instanceof Response ? path : relay(path);
}

export async function POST(request: Request, context: Context) {
  const refused = refuseWithoutUserSession(request) ?? refuseCrossOrigin(request);
  if (refused) return refused;
  const path = await target(context);
  if (path instanceof Response) return path;
  return relay(path, { method: "POST", json: true, body: await request.text() });
}

export async function DELETE(request: Request, context: Context) {
  const refused = refuseWithoutUserSession(request) ?? refuseCrossOrigin(request);
  if (refused) return refused;
  const path = await target(context);
  if (path instanceof Response) return path;
  // Only the two parameters the API reads are passed on.
  const asked = new URL(request.url).searchParams;
  const query = new URLSearchParams();
  for (const name of ["provider", "scope"]) {
    const value = asked.get(name);
    if (value !== null) query.set(name, value);
  }
  return relay(`${path}?${query.toString()}`, { method: "DELETE" });
}
