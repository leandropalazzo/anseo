import { getJson } from "@/lib/api/_client";

const headers = { "Cache-Control": "no-store" };

/** Notification count for the top bar, read with the server's API credentials. */
export async function GET(request: Request) {
  const window = new URL(request.url).searchParams.get("window") ?? "7d";
  if (window !== "1d" && window !== "7d" && window !== "30d") {
    return Response.json(
      { error: "invalid_parameter", message: "window must be 1d, 7d, or 30d." },
      { status: 400, headers },
    );
  }
  try {
    const { items } = await getJson<{ items: unknown[] }>(`/v1/anomalies?window=${window}`);
    return Response.json({ count: items.length }, { headers });
  } catch {
    return Response.json(
      { error: "upstream_unavailable", message: "Anomalies could not be loaded." },
      { status: 502, headers },
    );
  }
}
