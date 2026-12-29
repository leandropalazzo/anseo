import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { DashboardLibrary } from "@/components/dashboards/dashboard-library";
import { DashboardWorkspace } from "@/components/dashboards/dashboard-workspace";
import type { GlobalFilters } from "@/lib/dashboards/types";
import { makeSpec } from "./dashboard-fixtures";

vi.mock("next/navigation", () => ({ useRouter: () => ({ push: vi.fn() }) }));

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

const json = (status: number, body: unknown) => new Response(JSON.stringify(body), { status });
const permissions = { can_write: true, can_view_billing: true, can_share: true, can_duplicate: true };

const board = {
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
  widget_count: 1,
  permissions,
};
const widget = {
  id: "w1",
  recipe_id: "provider_sov_comparison",
  recipe_version: 1,
  params: {},
  widget_type: "provider_bar",
  title: "Providers",
  x: 0,
  y: 0,
  w: 4,
  h: 2,
  options: {},
};

describe("dashboard recovery and limits", () => {
  it("retries a failed filter read with the same filters", async () => {
    const filtered: string[] = [];
    vi.stubGlobal("fetch", async (path: string) => {
      const p = String(path);
      if (p.startsWith("/api/dashboards/d1/data")) {
        if (p.includes("override=true")) {
          filtered.push(p);
          if (filtered.length === 1) return json(500, { error: "internal_error", message: "Filter read failed." });
        }
        return json(200, {
          dashboard_id: "d1",
          global_filters: {},
          compare: { requested: "previous_period", applied: "previous_period" },
          widgets: [{ ...widget, widget_id: "w1", widget: makeSpec() }],
        });
      }
      return json(200, { ...board, widgets: [widget] });
    });

    render(<DashboardWorkspace dashboardId="d1" />);
    fireEvent.click(await screen.findByRole("button", { name: "7d" }));
    fireEvent.click(await screen.findByRole("button", { name: "Retry filters" }));
    await waitFor(() => expect(filtered).toHaveLength(2));
    await waitFor(() => expect(screen.queryByRole("button", { name: "Retry filters" })).toBeNull());
    expect(filtered[1]).toBe(filtered[0]);
    expect(screen.getByRole("button", { name: "7d" })).toHaveAttribute("aria-pressed", "true");
  });

  it("keeps the saved preset and its results when the reload after saving fails", async () => {
    let saved: GlobalFilters = {};
    let failReload = false;
    let hasSavedReloaded = false;
    const filtered: string[] = [];
    vi.stubGlobal("fetch", async (path: string, init: RequestInit = {}) => {
      const p = String(path);
      if (init.method === "PATCH") {
        saved = (JSON.parse(String(init.body)) as { global_filters: GlobalFilters }).global_filters;
        failReload = true;
        return json(200, { ...board, widgets: [widget], global_filters: saved });
      }
      if (p.startsWith("/api/dashboards/d1/data")) {
        const override = p.includes("override=true");
        if (override) filtered.push(p);
        if (!override && failReload) return json(500, { error: "internal_error", message: "Reload failed." });
        return json(200, {
          dashboard_id: "d1",
          global_filters: saved,
          compare: { requested: "previous_period", applied: "previous_period" },
          widgets: [
            !override && !hasSavedReloaded
              ? { ...widget, widget_id: "w1", widget: null, error: { code: "billing_forbidden" } }
              : { ...widget, widget_id: "w1", widget: makeSpec() },
          ],
        });
      }
      if (failReload) return json(500, { error: "internal_error", message: "Reload failed." });
      return json(200, { ...board, widgets: [widget], global_filters: saved });
    });

    render(<DashboardWorkspace dashboardId="d1" />);
    fireEvent.click(await screen.findByRole("button", { name: "7d" }));
    const save = screen.getByRole("button", { name: "Save preset" });
    await waitFor(() => expect(save).toBeEnabled());
    fireEvent.click(save);
    expect(await screen.findByText("Reload failed.", { exact: false })).toBeInTheDocument();
    await screen.findByRole("button", { name: "Retry" });
    expect(screen.queryByText(/Billing analytics are only visible/)).toBeNull();
    expect(filtered).toHaveLength(1);
    expect(screen.getByRole("button", { name: "7d" })).toHaveAttribute("aria-pressed", "true");
    expect(screen.queryByRole("button", { name: "Reset to saved" })).toBeNull();

    failReload = false;
    hasSavedReloaded = true;
    fireEvent.click(screen.getByRole("button", { name: "Retry" }));
    await waitFor(() => expect(screen.queryByText("Reload failed.", { exact: false })).toBeNull());
    expect(screen.getByRole("button", { name: "7d" })).toHaveAttribute("aria-pressed", "true");
  });

  it("disables duplication in the library at the dashboard limit", async () => {
    let count = 100;
    vi.stubGlobal("fetch", async (path: string) => {
      if (path === "/api/dashboard-templates") return json(200, { templates: [] });
      return json(200, {
        dashboards: Array.from({ length: count }, (_, i) => ({
          ...board,
          id: "d" + i,
          name: i === 0 ? "First board" : "Board " + i,
        })),
        permissions,
      });
    });
    const view = render(<DashboardLibrary />);
    const duplicate = await screen.findByRole("button", { name: "Duplicate First board" });
    expect(duplicate).toBeDisabled();
    expect(duplicate).toHaveAccessibleDescription(/limit of 100 dashboards/);
    expect(screen.getByRole("button", { name: "Share First board" })).toBeEnabled();
    view.unmount();

    count = 99;
    render(<DashboardLibrary />);
    expect(await screen.findByRole("button", { name: "Duplicate First board" })).toBeEnabled();
    expect(screen.queryByText(/limit of 100 dashboards/)).toBeNull();
  });
});
