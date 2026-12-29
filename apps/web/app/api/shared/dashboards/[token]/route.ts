import { proxy } from "@/lib/dashboards/bff";

export const dynamic = "force-dynamic";
export const revalidate = 0;

export async function GET(request: Request, { params }: { params: Promise<{ token: string }> }) {
  const { token } = await params;
  return proxy(request, { segments: ["shared", "dashboards", token], isPublic: true });
}
