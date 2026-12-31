import { isHostedMode } from "./mode";

/**
 * For BFF routes whose API route is self-host-only, closed to access tokens or
 * operator-only when hosted: answer here and send nothing upstream.
 */
export function refuseSelfHostOnly(): Response | null {
  if (!isHostedMode()) return null;
  return Response.json(
    { error: "not_available", message: "This is not available in the hosted product." },
    { status: 404, headers: { "Cache-Control": "no-store" } },
  );
}
