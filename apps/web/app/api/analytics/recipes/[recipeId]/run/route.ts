import { proxy } from "@/lib/dashboards/bff";

export async function POST(request: Request, { params }: { params: Promise<{ recipeId: string }> }) {
  const { recipeId } = await params;
  return proxy(request, { segments: ["analytics", "recipes", recipeId, "run"] });
}
