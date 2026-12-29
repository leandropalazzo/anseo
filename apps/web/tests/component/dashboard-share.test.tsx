import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { DashboardLibrary } from "@/components/dashboards/dashboard-library";
import { DashboardWorkspace } from "@/components/dashboards/dashboard-workspace";
import { BILLING_DENIED_MESSAGE, createShareLink } from "@/lib/api/dashboards";
import {
  PERMISSIONS_UNAVAILABLE_NOTE,
  SHARE_DENIED_NOTE,
  SHARE_UNAVAILABLE_NOTE,
  WRITE_UNAVAILABLE_NOTE,
} from "@/lib/dashboards/billing";

vi.mock("next/navigation", () => ({ useRouter: () => ({ push: vi.fn() }) }));

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

const json = (status: number, body: unknown) => new Response(JSON.stringify(body), { status });

const BOARD = {
  id: "d1",
  name: "Board one",
  description: null,
  template_id: null,
  global_filters: {},
  is_pinned: false,
  pinned_at: null,
  created_by: null,
  updated_by: null,
  created_at: "2026-05-01T00:00:00Z",
  updated_at: "2026-05-01T00:00:00Z",
};

const LINK = {
  id: "l1",
  created_at: "2026-05-01T00:00:00Z",
  expires_at: "2026-05-08T00:00:00Z",
  revoked_at: null,
  active: true,
};

function api(permissions: Record<string, boolean>) {
  const calls: string[] = [];
  vi.stubGlobal("fetch", async (path: string, init: RequestInit = {}) => {
    calls.push(`${init.method ?? "GET"} ${path}`);
    if (init.method === "DELETE") return new Response(null, { status: 204 });
    if (path.endsWith("/share-links")) return json(200, { share_links: [LINK] });
    if (path === "/api/dashboard-templates") return json(200, { templates: [] });
    if (path === "/api/dashboards") {
      return json(200, { dashboards: [{ ...BOARD, widget_count: 0, permissions }], permissions });
    }
    if (path.endsWith("/data")) return json(200, { widgets: [] });
    return json(200, { ...BOARD, widgets: [], permissions });
  });
  return calls;
}

const DENIED = { can_write: true, can_view_billing: false, can_share: false, can_duplicate: false };
const UNAVAILABLE = { ...DENIED, permissions_unavailable: true };

const views = [
  ["the library", () => <DashboardLibrary />, "Share Board one"],
  ["a dashboard", () => <DashboardWorkspace dashboardId="d1" />, "Share"],
] as const;

describe("sharing when new links are not allowed", () => {
  it.each(views)("still lists and revokes links from %s", async (_, view, trigger) => {
    const calls = api(DENIED);
    render(view());
    fireEvent.click(await screen.findByRole("button", { name: trigger }));
    const dialog = screen.getByTestId("share-dialog");
    const create = within(dialog).getByRole("button", { name: "Create share link" });
    expect(create).toBeDisabled();
    expect(create).toHaveAccessibleDescription(SHARE_DENIED_NOTE);
    fireEvent.click(await within(dialog).findByRole("button", { name: "Revoke" }));
    await within(dialog).findByText("Link revoked.");
    expect(calls).toContain("DELETE /api/dashboards/d1/share-links/l1");
  });

  it("reports an unavailable check apart from a denial", async () => {
    api(UNAVAILABLE);
    render(<DashboardLibrary />);
    expect(await screen.findByText(PERMISSIONS_UNAVAILABLE_NOTE)).toBeInTheDocument();
    cleanup();
    render(<DashboardWorkspace dashboardId="d1" />);
    expect(await screen.findByRole("button", { name: "Share" })).toHaveAccessibleDescription(SHARE_UNAVAILABLE_NOTE);
  });

  it.each(views)("offers viewers no Share control in %s, and says when the check failed", async (_, view, trigger) => {
    api({ can_write: false, can_view_billing: false, permissions_unavailable: true });
    render(view());
    expect(await screen.findByText(WRITE_UNAVAILABLE_NOTE)).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: trigger })).toBeNull();
  });

  it("words a refused link creation as a billing denial", async () => {
    vi.stubGlobal("fetch", async () =>
      json(403, { error: "auth_forbidden", detail: "the dashboard includes a widget that needs a capability you lack" }),
    );
    await expect(createShareLink("d1", 7)).rejects.toMatchObject({
      code: "billing_forbidden",
      message: BILLING_DENIED_MESSAGE,
    });
  });
});
