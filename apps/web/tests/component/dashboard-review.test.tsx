import { cleanup, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { DashboardLibrary } from "@/components/dashboards/dashboard-library";
import { DashboardWorkspace } from "@/components/dashboards/dashboard-workspace";
import { WidgetCard } from "@/components/dashboards/widgets/widget-card";
import { BILLING_SHARE_NOTE, BRAND_SHARE_NOTE } from "@/lib/dashboards/billing";
import { makeSpec } from "./dashboard-fixtures";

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

const billingWidget = {
  id: "w1",
  recipe_id: "credit_burn_and_margin_forecast",
  recipe_version: 1,
  params: {},
  widget_type: "kpi",
  title: "Credit burn",
  x: 0,
  y: 0,
  w: 4,
  h: 2,
  options: {},
};

describe("provider comparison delta", () => {
  it("shows the previous-period share-of-voice delta the engine returns", () => {
    render(
      <WidgetCard
        title="Providers"
        widgetType="provider_bar"
        state={{
          spec: makeSpec({
            series: [
              { id: "brand", label: "Acme", points: [{ x: "openai", y: 45.2 }] },
              { id: "competitor:Globex", label: "Globex", points: [{ x: "openai", y: 54.8 }] },
            ],
          }),
        }}
        compare
        compareRequested
        compareMode="previous_period"
      />,
    );
    expect(screen.getByTestId("provider-comparison-delta")).toHaveTextContent(
      "Share of voice vs previous period",
    );
    expect(screen.getByTestId("delta-badge")).toBeInTheDocument();
  });
});

describe("billing share and duplicate", () => {
  it("disables Share on a dashboard with a billing widget when the writer cannot view billing", async () => {
    vi.stubGlobal("fetch", async (path: string) => {
      if (String(path).endsWith("/data")) {
        return json(200, {
          dashboard_id: "d1",
          global_filters: {},
          compare: { requested: "previous_period", applied: "previous_period" },
          widgets: [
            {
              widget_id: "w1",
              widget_type: "kpi",
              title: "Credit burn",
              x: 0,
              y: 0,
              w: 4,
              h: 2,
              options: {},
              widget: null,
              error: { code: "billing_forbidden" },
            },
          ],
        });
      }
      return json(200, {
        ...BOARD,
        widgets: [billingWidget],
        permissions: { can_write: true, can_view_billing: false, can_share: false, can_duplicate: false },
      });
    });
    render(<DashboardWorkspace dashboardId="d1" />);
    const share = await screen.findByRole("button", { name: "Share" });
    await waitFor(() => expect(share).toBeDisabled());
    expect(screen.getByText(BILLING_SHARE_NOTE)).toBeInTheDocument();
  });

  it("disables library Share and Duplicate for a billing dashboard when billing is hidden", async () => {
    vi.stubGlobal("fetch", async (path: string) => {
      if (path === "/api/dashboard-templates") return json(200, { templates: [] });
      if (path === "/api/dashboards") {
        return json(200, {
          dashboards: [{ ...BOARD, widget_count: 1, permissions: { can_write: true, can_view_billing: false, can_share: false, can_duplicate: false } }],
          permissions: { can_write: true, can_view_billing: false, can_share: false, can_duplicate: false },
        });
      }
      return json(200, {
        ...BOARD,
        widgets: [billingWidget],
        permissions: { can_write: true, can_view_billing: false, can_share: false, can_duplicate: false },
      });
    });
    render(<DashboardLibrary />);
    const share = await screen.findByRole("button", { name: "Share Board one" });
    await waitFor(() => expect(share).toBeDisabled());
    expect(screen.getByRole("button", { name: "Duplicate Board one" })).toBeDisabled();
    expect(screen.getByText(BILLING_SHARE_NOTE)).toBeInTheDocument();
  });
});

describe("unregistered widget that stores a brand", () => {
  it("follows the server's share and duplicate grants and renders it as unavailable", async () => {
    const brand_id = "0196f000-0000-7000-8000-000000000002";
    const widget = {
      ...billingWidget,
      recipe_id: "provider_sov_trend",
      params: { window_days: 30, brand_id },
      widget_type: "time_series",
      title: "SoV Trend by Provider",
    };
    const permissions = { can_write: true, can_view_billing: false, can_share: false, can_duplicate: true };
    vi.stubGlobal("fetch", async (path: string) => {
      if (path === "/api/dashboard-templates") return json(200, { templates: [] });
      if (path === "/api/dashboards") {
        return json(200, {
          dashboards: [{ ...BOARD, widget_count: 1, permissions }],
          permissions: { can_write: true, can_view_billing: false },
        });
      }
      if (String(path).endsWith("/data")) {
        return json(200, {
          dashboard_id: "d1",
          global_filters: {},
          compare: { requested: "previous_period", applied: "previous_period" },
          widgets: [
            {
              widget_id: "w1",
              widget_type: widget.widget_type,
              title: widget.title,
              x: 0,
              y: 0,
              w: 4,
              h: 2,
              options: {},
              widget: makeSpec({
                recipe_id: widget.recipe_id,
                title: widget.recipe_id,
                chart_type: "table",
                series: [],
                kpi_summary: [],
                table: { columns: [], rows: [] },
                lineage: { metrics: [], sources: [], definitions: [] },
                freshness: { as_of: null, rule: "unavailable" },
                parameters: widget.params,
                status: "source_unavailable",
                message: "This recipe is not available on this deployment.",
              }),
            },
          ],
        });
      }
      return json(200, { ...BOARD, widgets: [widget], permissions });
    });

    render(<DashboardWorkspace dashboardId="d1" />);
    expect(await screen.findByText("This recipe is not available on this deployment.")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Share" })).toBeDisabled();
    expect(screen.getByText(BRAND_SHARE_NOTE)).toBeInTheDocument();
    expect(document.body).not.toHaveTextContent(brand_id);
    cleanup();

    render(<DashboardLibrary />);
    const share = await screen.findByRole("button", { name: "Share Board one" });
    await waitFor(() => expect(share).toBeDisabled());
    expect(screen.getByRole("button", { name: "Duplicate Board one" })).toBeEnabled();
    expect(screen.getByText(BRAND_SHARE_NOTE)).toBeInTheDocument();
  });
});
