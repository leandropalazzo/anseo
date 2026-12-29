import { cleanup, render, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { GET } from "@/app/api/analytics/anomalies/route";
import { Topbar } from "@/components/shell/topbar";

vi.mock("next/navigation", () => ({
  usePathname: () => "/app/dashboards",
  useRouter: () => ({ push: vi.fn(), refresh: vi.fn() }),
}));
vi.mock("@/lib/projects", async (original) => ({
  ...(await original<typeof import("@/lib/projects")>()),
  getSelectedProject: async () => "anseo",
}));

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

const json = (status: number, body: unknown) => new Response(JSON.stringify(body), { status });

describe("topbar anomaly notifications", () => {
  it("loads the notification count through a same-origin route", async () => {
    const calls: string[] = [];
    vi.stubGlobal("fetch", async (path: string) => {
      calls.push(String(path));
      if (String(path).startsWith("/api/analytics/anomalies")) return json(200, { count: 2 });
      return json(200, { name: "anseo" });
    });
    const { container } = render(<Topbar onOpenPalette={() => {}} />);
    await waitFor(() => expect(calls).toContain("/api/analytics/anomalies?window=7d"));
    await waitFor(() => expect(container.textContent).toContain("2"));
    expect(calls.every((path) => path.startsWith("/api/"))).toBe(true);
  });

  it("reads anomalies on the server and returns only the count", async () => {
    const calls: string[] = [];
    vi.stubGlobal("fetch", async (path: string) => {
      calls.push(String(path));
      if (String(path).includes("/v1/projects")) return json(200, { projects: [] });
      return json(200, { items: [{ id: "a1" }, { id: "a2" }], trace_id: "t" });
    });
    const response = await GET(new Request("http://localhost:3000/api/analytics/anomalies?window=7d"));
    expect(response.status).toBe(200);
    expect(await response.json()).toEqual({ count: 2 });
    expect(calls.some((path) => path.endsWith("/v1/anomalies?window=7d"))).toBe(true);
    expect(response.headers.get("Cache-Control")).toBe("no-store");
  });

  it("rejects unknown windows and reports upstream failures", async () => {
    const fetchMock = vi.fn(async () => json(500, {}));
    vi.stubGlobal("fetch", fetchMock);
    const invalid = await GET(new Request("http://localhost:3000/api/analytics/anomalies?window=forever"));
    expect(invalid.status).toBe(400);
    expect(fetchMock).not.toHaveBeenCalled();

    const failed = await GET(new Request("http://localhost:3000/api/analytics/anomalies"));
    expect(failed.status).toBe(502);
    expect(await failed.json()).toEqual({
      error: "upstream_unavailable",
      message: "Anomalies could not be loaded.",
    });
  });
});
