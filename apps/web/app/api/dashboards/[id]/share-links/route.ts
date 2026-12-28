import { proxy } from "@/lib/dashboards/bff";

async function handle(request: Request, { params }: { params: Promise<{ id: string }> }) {
  const { id } = await params;
  return proxy(request, {
    segments: ["dashboards", id, "share-links"],
    preserve: ["token", "url"],
  });
}

export { handle as GET, handle as POST };
