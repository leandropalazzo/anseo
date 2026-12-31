// Shared by the hosted settings routes for billing, project provider keys and
// analytics model keys (Story 66.7). Server-only.
//
// These routes exist only in hosted mode and act only for a signed-in user:
// the upstream call carries that user's access token (`apiFetch`) and never an
// API key. Nothing here logs: request bodies on these routes hold secrets.

import { isHostedMode } from "@/lib/auth/mode";
import { apiFetch, type ApiRequest } from "@/lib/auth/upstream";

const noStore = { "Cache-Control": "no-store" };

export function refusal(status: number, error: string, message: string): Response {
  return Response.json({ error, message }, { status, headers: noStore });
}

/**
 * Call first. Self-host has no such route, and a request presenting a
 * credential of its own (an API key or an `Authorization` header) is refused
 * here: nothing it sends is ever forwarded.
 */
export function refuseWithoutUserSession(request: Request): Response | null {
  if (!isHostedMode()) return new Response("Not Found", { status: 404 });
  if (request.headers.has("x-anseo-api-key") || request.headers.has("authorization")) {
    return refusal(403, "api_key_not_accepted", "Sign in to use this. API keys are not accepted here.");
  }
  return null;
}

/** The API's answer for the browser: its status and body, none of its headers. */
export async function relay(path: string, request: ApiRequest = {}): Promise<Response> {
  let upstream: Response;
  try {
    upstream = await apiFetch(path, request);
  } catch {
    return refusal(502, "upstream_unavailable", "The service could not be reached. Try again shortly.");
  }
  if (upstream.status === 204) return new Response(null, { status: 204, headers: noStore });
  return new Response(await upstream.text(), {
    status: upstream.status,
    headers: { "Content-Type": "application/json", ...noStore },
  });
}

const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

/** A project id is placed in the upstream path, so only a UUID is accepted. */
export const isProjectId = (value: string): boolean => UUID.test(value);
