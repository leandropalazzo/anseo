import { proxy } from "@/lib/dashboards/bff";

export async function PUT(request: Request, { params }: { params: Promise<{ id: string }> }) {
  const { id } = await params;
  return proxy(request, { segments: ["dashboards", id, "layout"] });
}
