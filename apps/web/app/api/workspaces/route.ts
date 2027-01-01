// Self-serve workspace provisioning BFF route (Story 66.6, AC7).
//
// Hosted mode only. Rejects cross-origin requests, verifies an AuthKit session,
// checks the provisioning switch, and forwards the signed-in user's WorkOS
// access token plus the Turnstile token to the API. The API itself verifies
// Turnstile; this route never sends any "verified" flag or API key.

import { API_BASE_URL } from "@/lib/auth/api-probe";
import { isHostedMode, isSelfServeProvisioningEnabled } from "@/lib/auth/mode";
import { refuseCrossOrigin } from "@/lib/auth/same-origin";

const NO_STORE = { "Cache-Control": "no-store" };
const MAX_BODY_BYTES = 8 * 1024;

/**
 * The upstream headers. When ANSEO_WEB_CLIENT_IP_SOURCE_HEADER names the
 * header the hosting platform sets to the real client address (for example
 * Fly-Client-IP), and ANSEO_CLIENT_IP_HEADER names the header the API reads
 * from its trusted BFF, that one address is forwarded. Browser-chosen headers
 * such as X-Forwarded-For are never forwarded. Without both settings nothing
 * is sent and the API applies only its per-user limit.
 */
function upstreamHeaders(request: Request, accessToken: string): Record<string, string> {
  const headers: Record<string, string> = {
    Authorization: `Bearer ${accessToken}`,
    "Content-Type": "application/json",
  };
  const source = process.env.ANSEO_WEB_CLIENT_IP_SOURCE_HEADER?.trim().toLowerCase();
  const target = process.env.ANSEO_CLIENT_IP_HEADER?.trim().toLowerCase();
  if (!source || !target) return headers;
  const value = request.headers.get(source)?.split(",")[0]?.trim() ?? "";
  if (/^[0-9a-fA-F:.]{3,45}$/.test(value)) headers[target] = value;
  return headers;
}

function jsonResponse(body: unknown, status: number, extraHeaders?: Record<string, string>): Response {
  return Response.json(body, { status, headers: { ...NO_STORE, ...extraHeaders } });
}

export async function POST(request: Request): Promise<Response> {
  if (!isHostedMode()) {
    return new Response(null, { status: 404, headers: NO_STORE });
  }

  const forbidden = refuseCrossOrigin(request);
  if (forbidden) return forbidden;

  const { withAuth, refreshSession } = await import("@workos-inc/authkit-nextjs");
  const { user, accessToken } = await withAuth();
  if (!user || !accessToken) {
    return jsonResponse({ error: "unauthenticated", message: "Sign in to continue." }, 401);
  }

  if (!isSelfServeProvisioningEnabled()) {
    return jsonResponse(
      {
        error: "provisioning_disabled",
        message: "Self-serve workspace creation is not enabled.",
      },
      403,
    );
  }

  const rawText = await request.text();
  if (Buffer.byteLength(rawText, "utf8") > MAX_BODY_BYTES) {
    return jsonResponse(
      { error: "payload_too_large", message: "The request body is too large." },
      413,
    );
  }

  let parsed: { workspace_name?: unknown; turnstile_token?: unknown };
  try {
    parsed = rawText.trim() === "" ? {} : (JSON.parse(rawText) as Record<string, unknown>);
  } catch {
    return jsonResponse(
      { error: "invalid_request", message: "The request body must be valid JSON." },
      400,
    );
  }
  if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
    return jsonResponse(
      { error: "invalid_request", message: "The request body must be a JSON object." },
      400,
    );
  }

  const workspaceName =
    typeof parsed.workspace_name === "string" && parsed.workspace_name.trim() !== ""
      ? parsed.workspace_name.trim()
      : undefined;
  const turnstileToken =
    typeof parsed.turnstile_token === "string" && parsed.turnstile_token.trim() !== ""
      ? parsed.turnstile_token.trim()
      : undefined;

  const upstreamBody: { workspace_name?: string; turnstile_token?: string } = {};
  if (workspaceName !== undefined) upstreamBody.workspace_name = workspaceName;
  if (turnstileToken !== undefined) upstreamBody.turnstile_token = turnstileToken;

  let upstream: Response;
  try {
    upstream = await fetch(`${API_BASE_URL}/v1/workspaces`, {
      method: "POST",
      headers: upstreamHeaders(request, accessToken),
      body: JSON.stringify(upstreamBody),
      cache: "no-store",
    });
  } catch {
    return jsonResponse(
      {
        error: "service_unavailable",
        message: "Workspace provisioning is temporarily unavailable.",
      },
      503,
    );
  }

  let data: Record<string, unknown> = {};
  try {
    const json = (await upstream.json()) as unknown;
    if (json && typeof json === "object" && !Array.isArray(json)) {
      data = json as Record<string, unknown>;
    }
  } catch {
    // Upstream returned a non-JSON body; preserve status with an empty payload.
  }

  if (
    (upstream.status === 200 || upstream.status === 201) &&
    data.session_refresh_required === true &&
    typeof data.workos_organization_id === "string" &&
    data.workos_organization_id.trim() !== ""
  ) {
    try {
      await refreshSession({ organizationId: data.workos_organization_id });
    } catch {
      // Leave session_refresh_required in the response so the browser can recover cleanly.
    }
  }

  const extraHeaders: Record<string, string> = {};
  const retryAfter = upstream.headers.get("retry-after");
  if (retryAfter) extraHeaders["Retry-After"] = retryAfter;

  return jsonResponse(data, upstream.status, extraHeaders);
}
