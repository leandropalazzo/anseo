import { proxy } from "@/lib/dashboards/bff";

function handle(request: Request) {
  return proxy(request, { segments: ["dashboards"] });
}

export { handle as GET, handle as POST };
