import { proxy } from "@/lib/dashboards/bff";

export async function GET(request: Request, { params }: { params: Promise<{ id: string }> }) {
  const { id } = await params;
  const keys = [...new URL(request.url).searchParams.keys()];
  return proxy(request, {
    segments: ["dashboards", id, "data"],
    query: Object.fromEntries(keys.map((key) => [key, key])),
  });
}
