import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { DashboardWorkspace } from "@/components/dashboards/dashboard-workspace";
import { DUPLICATE_DENIED_NOTE } from "@/lib/dashboards/billing";

const push = vi.fn();
vi.mock("next/navigation", () => ({ useRouter: () => ({ push }) }));

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  push.mockClear();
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

function api({ canDuplicate = true, count = 1 } = {}) {
  const calls: string[] = [];
  const permissions = { can_write: true, can_view_billing: true, can_share: true, can_duplicate: canDuplicate };
  vi.stubGlobal("fetch", async (path: string, init: RequestInit = {}) => {
    calls.push(`${init.method ?? "GET"} ${path}`);
    if (path.endsWith("/duplicate")) return json(201, { ...BOARD, id: "d2", widgets: [] });
    if (path === "/api/dashboards") {
      return json(200, { dashboards: Array.from({ length: count }, () => ({ ...BOARD, widget_count: 0 })), permissions });
    }
    if (path.endsWith("/data")) return json(200, { widgets: [] });
    return json(200, { ...BOARD, widgets: [], permissions });
  });
  return calls;
}

const duplicateButton = () => screen.findByRole("button", { name: "Duplicate" });

describe("dashboard view header actions", () => {
  it("duplicates the dashboard and opens the copy", async () => {
    const calls = api();
    render(<DashboardWorkspace dashboardId="d1" />);
    fireEvent.click(await duplicateButton());
    await waitFor(() => expect(push).toHaveBeenCalledWith("/app/dashboards/d2"));
    expect(calls).toContain("POST /api/dashboards/d1/duplicate");
  });

  it("stops at the 100-dashboard limit", async () => {
    const calls = api({ count: 100 });
    render(<DashboardWorkspace dashboardId="d1" />);
    fireEvent.click(await duplicateButton());
    expect(await screen.findByText(/limit of 100 dashboards/)).toBeInTheDocument();
    expect(await duplicateButton()).toBeDisabled();
    expect(calls).not.toContain("POST /api/dashboards/d1/duplicate");
  });

  it("keeps the billing lock on Duplicate", async () => {
    api({ canDuplicate: false });
    render(<DashboardWorkspace dashboardId="d1" />);
    const button = await duplicateButton();
    expect(button).toBeDisabled();
    expect(button).toHaveAccessibleDescription(DUPLICATE_DENIED_NOTE);
  });

  it("opens and closes the share and export panel on the page", async () => {
    api();
    render(<DashboardWorkspace dashboardId="d1" />);
    const toggle = await screen.findByRole("button", { name: "Share or export" });
    fireEvent.click(toggle);
    expect(screen.getByRole("region", { name: "Share and export" })).toHaveFocus();
    fireEvent.click(toggle);
    expect(screen.queryByRole("region", { name: "Share and export" })).toBeNull();
  });
});
