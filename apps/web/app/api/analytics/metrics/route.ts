import { proxy } from "@/lib/dashboards/bff";

export function GET(request: Request) {
  return proxy(request, { segments: ["analytics", "metrics"], query: { q: "query" } });
}
