import { proxy } from "@/lib/dashboards/bff";

export async function GET(request: Request, { params }: { params: Promise<{ token: string }> }) {
  const { token } = await params;
  return proxy(request, { segments: ["shared", "dashboards", token], isPublic: true });
}
