import { proxy } from "@/lib/dashboards/bff";

export function POST(request: Request) {
  return proxy(request, { segments: ["analytics", "ask"] });
}
