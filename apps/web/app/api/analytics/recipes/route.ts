import { proxy } from "@/lib/dashboards/bff";

export function GET(request: Request) {
  // The API names the search parameter `query`.
  return proxy(request, {
    segments: ["analytics", "recipes"],
    query: { q: "query", topic: "topic", limit: "limit" },
  });
}
