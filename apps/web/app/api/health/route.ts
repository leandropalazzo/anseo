// Liveness of the web server itself. Public in every mode; reads nothing.

export function GET() {
  return Response.json({ status: "ok" }, { headers: { "Cache-Control": "no-store" } });
}
