import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { ShareDialog, SHARE_CONFLICT_MESSAGE } from "@/components/dashboards/share-dialog";
import { SharedDashboard } from "@/components/dashboards/shared-dashboard";
import { SHARED_WITHHELD_MESSAGE, WidgetCard } from "@/components/dashboards/widgets/widget-card";
import type { WidgetSpec } from "@/lib/dashboards/types";
import { makeSpec } from "./dashboard-fixtures";

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

const json = (status: number, body: unknown) => new Response(JSON.stringify(body), { status });

describe("409 share_conflict", () => {
  it("asks the user to create the share link again", async () => {
    vi.stubGlobal("fetch", async (path: string, init: RequestInit = {}) => {
      if (init.method === "POST") {
        return json(409, {
          error: "share_conflict",
          message: "the dashboard changed while the share link was being created; retry",
        });
      }
      if (String(path).endsWith("/share-links")) return json(200, { share_links: [] });
      return json(404, { error: "not_found", message: "not found" });
    });
    render(<ShareDialog dashboardId="d1" onClose={() => {}} />);
    fireEvent.click(await screen.findByRole("button", { name: "Create share link" }));
    expect(await screen.findByRole("alert")).toHaveTextContent(SHARE_CONFLICT_MESSAGE);
    expect(screen.queryByTestId("share-url")).toBeNull();
    expect(screen.getByRole("button", { name: "Create share link" })).toBeEnabled();
  });
});

describe("withheld shared widgets", () => {
  it("renders a null title, empty options and a null widget without leaking a title", async () => {
    vi.stubGlobal("fetch", async () =>
      json(200, {
        name: "Shared board",
        description: null,
        global_filters: { compare: "previous_period" },
        compare: { requested: "previous_period", applied: "previous_period" },
        widgets: [
          {
            widget_type: "kpi",
            title: null,
            x: 0,
            y: 0,
            w: 4,
            h: 2,
            options: {},
            widget: null,
            error: { code: "billing_forbidden" },
          },
          {
            widget_type: "kpi",
            title: null,
            x: 4,
            y: 0,
            w: 4,
            h: 2,
            options: {},
            widget: null,
          },
        ],
      }),
    );
    render(<SharedDashboard token="tok" />);
    const withheld = await screen.findByRole("region", { name: SHARED_WITHHELD_MESSAGE });
    expect(within(withheld).getByTestId("widget-withheld")).toHaveTextContent(SHARED_WITHHELD_MESSAGE);
    // A null widget without a withheld code is an honest empty state, not a crash.
    expect(screen.getByRole("region", { name: "Widget" })).toBeInTheDocument();
    expect(screen.queryByText("credit_burn_and_margin_forecast")).toBeNull();
  });

  it.each(["billing_forbidden", "brand_forbidden"])("describes %s once, in neutral words", async (code) => {
    vi.stubGlobal("fetch", async () =>
      json(200, {
        name: "Shared board",
        description: null,
        global_filters: {},
        compare: { requested: "previous_period", applied: "previous_period" },
        widgets: [
          { widget_type: "kpi", title: "Hidden title", x: 0, y: 0, w: 4, h: 2, options: {}, widget: makeSpec(), error: { code } },
        ],
      }),
    );
    render(<SharedDashboard token="tok" />);
    const card = await screen.findByRole("region", { name: SHARED_WITHHELD_MESSAGE });
    expect(card.textContent).toBe(SHARED_WITHHELD_MESSAGE);
    expect(within(card).queryByRole("heading")).toBeNull();
    expect(within(card).queryByRole("button")).toBeNull();
    expect(document.body).not.toHaveTextContent(/billing|brand|withheld|owners|admins|role|Hidden title|45\.2/i);
  });

  it("uses the snapshotted comparison returned by the shared view", async () => {
    vi.stubGlobal("fetch", async () =>
      json(200, {
        name: "Shared board",
        description: null,
        global_filters: { compare: "none" },
        compare: { requested: "none", applied: "none" },
        widgets: [
          {
            widget_type: "provider_bar",
            title: "Providers",
            x: 0,
            y: 0,
            w: 6,
            h: 4,
            options: {},
            widget: makeSpec({
              series: [
                { id: "brand", label: "Acme", points: [{ x: "openai", y: 45.2 }] },
                { id: "competitor:Globex", label: "Globex", points: [{ x: "openai", y: 54.8 }] },
              ],
              kpi_summary: makeSpec().kpi_summary.map((k) => ({ ...k, delta: null })),
            }),
          },
        ],
      }),
    );
    render(<SharedDashboard token="tok" />);
    expect(await screen.findByRole("region", { name: "Providers" })).toBeInTheDocument();
    expect(
      screen.queryByText("Comparison with the previous period isn't available for this widget."),
    ).toBeNull();
  });
});

describe("provider comparison wording", () => {
  const series = [
    { id: "brand", label: "Acme", points: [{ x: "openai", y: 45.2 }] },
    { id: "competitor:Globex", label: "Globex", points: [{ x: "openai", y: 54.8 }] },
  ];
  const spec = (): WidgetSpec =>
    makeSpec({ series, kpi_summary: makeSpec().kpi_summary.map((k) => ({ ...k, delta: null })) });

  it("keeps the previous-period wording for a previous-period request", () => {
    render(
      <WidgetCard
        title="Providers"
        widgetType="provider_bar"
        state={{ spec: spec() }}
        compare={false}
        compareRequested
      />,
    );
    expect(
      screen.getByText("Comparison with the previous period isn't available for this widget."),
    ).toBeInTheDocument();
  });
});

void waitFor;
