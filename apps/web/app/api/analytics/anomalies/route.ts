import { fetchAnomalies } from "@/lib/api/anomalies";
import { isHostedMode } from "@/lib/auth/mode";
import { apiFetch, relayRefusal } from "@/lib/auth/upstream";

const headers = { "Cache-Control": "no-store" };

/** Notification count for the top bar, read with the caller's API credentials. */
export async function GET(request: Request) {
  const window = new URL(request.url).searchParams.get("window") ?? "7d";
  if (window !== "1d" && window !== "7d" && window !== "30d") {
    return Response.json(
      { error: "invalid_parameter", message: "window must be 1d, 7d, or 30d." },
      { status: 400, headers },
    );
  }
  try {
    if (isHostedMode()) {
      // A route handler can refresh the session, which a server render cannot.
      const upstream = await apiFetch(`/v1/anomalies?window=${window}`);
      if (upstream.status === 401 || upstream.status === 409) return relayRefusal(upstream);
      if (!upstream.ok) throw new Error("anomalies unavailable");
      const { items } = (await upstream.json()) as { items: unknown[] };
      return Response.json({ count: items.length }, { headers });
    }
    const items = await fetchAnomalies(window);
    return Response.json({ count: items.length }, { headers });
  } catch {
    return Response.json(
      { error: "upstream_unavailable", message: "Anomalies could not be loaded." },
      { status: 502, headers },
    );
  }
}
