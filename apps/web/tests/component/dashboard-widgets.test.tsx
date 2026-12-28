import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";

import { WidgetCard, type WidgetState } from "@/components/dashboards/widgets/widget-card";
import { WIDGET_TYPES, type WidgetSpec, type WidgetType } from "@/lib/dashboards/types";
import { makeSpec } from "./dashboard-fixtures";

afterEach(cleanup);

const points = [
  { x: 0, date: "2026-05-01", y: 3 },
  { x: 1, date: "2026-05-02", y: null },
  { x: 2, date: "2026-05-03", y: 5 },
];

const SPECS: Record<WidgetType, Partial<WidgetSpec>> = {
  kpi: {},
  time_series: { chart_type: "line", series: [{ id: "current", label: "Current period", points }] },
  provider_bar: {},
  citation_matrix: { chart_type: "table" },
  readiness_scatter: {
    chart_type: "scatter",
    series: [{ id: "domains", label: "Domains", points: [{ x: 70, y: 30, domain: "example.com" }] }],
  },
  claim_gap_list: {
    chart_type: "list",
    table: {
      columns: ["claim", "provider", "support", "fact_key"],
      rows: [["Acme has no free tier.", "openai", "contradicted", "pricing"]],
    },
  },
};

const card = (type: WidgetType, state: WidgetState, compare = false) =>
  render(<WidgetCard title="Widget" widgetType={type} state={state} compare={compare} />);

describe("dashboard widgets", () => {
  it.each(WIDGET_TYPES.map((t) => t.type))("renders the %s widget with its lineage", (type) => {
    const { container } = card(type, { spec: makeSpec(SPECS[type]) });
    expect(container.querySelector('[data-state="ok"]')).not.toBeNull();
    const lineage = screen.getByTestId("lineage-badge");
    expect(lineage).toHaveTextContent("provider_sov_comparison v1");
    expect(lineage).toHaveTextContent("Share of mention runs.");
    expect(lineage).toHaveTextContent("mentions.entity");
    expect(lineage).toHaveTextContent("last completed run");
    expect(lineage).toHaveTextContent("2026-05-31T09:00:00Z");
  });

  it("gives charts an accessible name", () => {
    card("time_series", { spec: makeSpec(SPECS.time_series) });
    expect(screen.getByRole("img", { name: /line chart of Current period/ })).toBeInTheDocument();
    cleanup();
    card("readiness_scatter", { spec: makeSpec(SPECS.readiness_scatter) });
    expect(screen.getByRole("img", { name: /1 audited domains/ })).toBeInTheDocument();
    cleanup();
    card("provider_bar", { spec: makeSpec() });
    expect(screen.getByRole("img", { name: "Acme on OpenAI: 45.2%" })).toBeInTheDocument();
  });

  it("shows the delta only when comparing", () => {
    card("kpi", { spec: makeSpec() }, true);
    expect(screen.getByTestId("delta-badge")).toHaveTextContent("+2.5 pts");
    cleanup();
    card("kpi", { spec: makeSpec() }, false);
    expect(screen.queryByTestId("delta-badge")).toBeNull();
  });

  it("renders loading, empty, error and source_unavailable honestly", () => {
    card("kpi", { loading: true });
    expect(screen.getByRole("status")).toHaveTextContent("Loading widget");
    cleanup();
    card("kpi", { spec: makeSpec({ status: "empty", message: "No data matches these parameters." }) });
    expect(screen.getByText("No data matches these parameters.")).toBeInTheDocument();
    expect(screen.queryByTestId("kpi-value")).toBeNull();
    cleanup();
    card("kpi", { spec: null, error: "recipe_timeout" });
    expect(screen.getByRole("alert")).toHaveTextContent("took too long");
    cleanup();
    card("kpi", { spec: makeSpec({ status: "source_unavailable" }) });
    expect(screen.getByText("Source unavailable")).toBeInTheDocument();
    expect(screen.queryByTestId("kpi-value")).toBeNull();
  });

  it.each([
    ["billing_forbidden", "Billing analytics are only visible to owners, admins, and billing members."],
    ["brand_forbidden", "a brand that is not visible to your role."],
  ])("withholds every widget type on %s, even when a spec is passed", (error, copy) => {
    for (const { type } of WIDGET_TYPES) {
      for (const loading of [false, true]) {
        const { container } = card(type, { spec: makeSpec(SPECS[type]), error, loading }, true);
        const withheld = screen.getByTestId("widget-withheld");
        expect(withheld).toHaveTextContent("Widget withheld");
        expect(withheld).toHaveTextContent(copy);
        expect(container.querySelector('[data-state="ok"]')).toBeNull();
        expect(screen.queryByTestId("lineage-badge")).toBeNull();
        expect(screen.queryByTestId("kpi-value")).toBeNull();
        expect(screen.queryByRole("img")).toBeNull();
        expect(screen.queryByRole("table")).toBeNull();
        expect(screen.queryByRole("listitem")).toBeNull();
        expect(container.textContent).not.toMatch(/45\.2|OpenAI|Acme|example\.com/i);
        cleanup();
      }
    }
  });
});
