import { proxy } from "@/lib/dashboards/bff";

async function handle(
  request: Request,
  { params }: { params: Promise<{ id: string; widgetId: string }> },
) {
  const { id, widgetId } = await params;
  return proxy(request, { segments: ["dashboards", id, "widgets", widgetId] });
}

export { handle as PATCH, handle as DELETE };
