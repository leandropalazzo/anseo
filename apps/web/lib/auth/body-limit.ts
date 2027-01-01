// Request body limits (Story 66.2). The proxy runs on API routes, so Next.js
// buffers each body and silently truncates it past `proxyClientMaxBodySize`.
// `next.config.ts` sets that limit from here and the proxy refuses anything
// that would not fit, so a partial body is never forwarded. No imports: the
// config loader reads this file too.

const MB = 1024 * 1024;

/**
 * Whether an `ANSEO_WEB_AUTH_MODE` value selects hosted mode. The one place
 * that decides it, so the config loader, the demo switch and `getAuthMode`
 * agree on a value padded by an env file (`workos `, `workos\r`).
 */
export const isWorkosMode = (value: string | undefined): boolean => value?.trim() === "workos";

/**
 * Self-host had no limit before the proxy covered API routes (ingest uploads can
 * be large). Hosted stays small: a body is buffered before sign-in is checked.
 */
export const bodyLimit = (hosted: boolean): number => (hosted ? 10 * MB : 1024 * MB);

/** A refusal for a body that would, or might, be truncated; otherwise `null`. */
export function refuseIncompleteBody(request: Request, hosted: boolean): Response | null {
  const declared = request.headers.get("content-length");
  if (declared !== null && Number(declared) > bodyLimit(hosted)) {
    return refusal(413, "payload_too_large", "The request body is too large.");
  }
  // A chunked body's size is unknown until Next.js has already cut it off.
  if (hosted && declared === null && request.headers.has("transfer-encoding")) {
    return refusal(411, "length_required", "Send the request with a Content-Length.");
  }
  return null;
}

function refusal(status: number, error: string, message: string): Response {
  return Response.json({ error, message }, { status, headers: { "Cache-Control": "no-store" } });
}
