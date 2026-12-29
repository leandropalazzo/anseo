import { proxy } from "@/lib/dashboards/bff";

export async function DELETE(
  request: Request,
  { params }: { params: Promise<{ id: string; linkId: string }> },
) {
  const { id, linkId } = await params;
  return proxy(request, { segments: ["dashboards", id, "share-links", linkId] });
}
