// @vitest-environment node
import { NextRequest } from "next/server";
import { afterEach, describe, expect, it, vi } from "vitest";

import { proxy as middleware } from "@/proxy";

afterEach(() => vi.unstubAllGlobals());

const visit = async (path: string) => {
  const upstream = vi.fn(async () => new Response(JSON.stringify({ projects: [{ name: "Client One" }] })));
  vi.stubGlobal("fetch", upstream);
  const response = await middleware(new NextRequest(`http://localhost:3000${path}`));
  return { upstream, cookie: response.headers.get("set-cookie") };
};

describe("project auto-select", () => {
  it.each(["/shared/dashboards/token", "/api/shared/dashboards/token"])(
    "tells an anonymous visitor of %s nothing about projects",
    async (path) => {
      const { upstream, cookie } = await visit(path);
      expect(cookie).toBeNull();
      expect(upstream).not.toHaveBeenCalled();
    },
  );

  it("still selects a project for the app", async () => {
    const { cookie } = await visit("/app/dashboards");
    expect(cookie).toContain("anseo_project=");
  });
});
