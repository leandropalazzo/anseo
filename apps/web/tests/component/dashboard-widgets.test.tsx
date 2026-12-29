import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";

import { SHARED_WITHHELD_MESSAGE, WidgetCard, type WidgetState } from "@/components/dashboards/widgets/widget-card";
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
        expect(container.querySelector('[data-state="error"]')).toBeNull();
        expect(screen.queryByRole("alert")).toBeNull();
        expect(screen.queryByRole("button", { name: /retry/i })).toBeNull();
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

it.each(["billing_forbidden", "brand_forbidden"])("withholds every type neutrally on a shared view for %s", (error) => {
  for (const { type } of WIDGET_TYPES) {
    const { container } = card(type, { spec: makeSpec(SPECS[type]), error, shared: true }, true);
    expect(container.textContent).toBe(SHARED_WITHHELD_MESSAGE);
    expect(screen.queryByTestId("lineage-badge")).toBeNull();
    cleanup();
  }
});

// Shapes as crates/analytics/src/semantic/shape.rs returns them.
const READINESS = makeSpec({
  recipe_id: "readiness_vs_citation_correlation",
  kpi_summary: [
    { metric_id: "readiness_citation_correlation", label: "Correlation", value: 0.62, unit: "coefficient", delta: null },
    { metric_id: "readiness_score", label: "Average readiness", value: 80, unit: "score", delta: null },
    { metric_id: "domain_citation_rate", label: "Average citation rate", value: 47.5, unit: "percent", delta: null },
  ],
});

describe("KPI headline", () => {
  const kpiCard = (title: string, spec = READINESS) =>
    render(<WidgetCard title={title} widgetType="kpi" state={{ spec }} compare />);

  it.each(["Readiness Score", "Readiness KPIs"])("headlines average readiness for %s", (title) => {
    kpiCard(title);
    expect(screen.getByTestId("kpi-value")).toHaveTextContent("80");
    expect(screen.getByTestId("kpi-label")).toHaveTextContent("Average readiness");
    expect(screen.getByRole("group", { name: `${title} content` })).toHaveTextContent("Correlation0.62");
    expect(screen.getByRole("group", { name: `${title} content` })).toHaveTextContent("Average citation rate47.5%");
  });

  it("keeps the recipe metric when the title names another KPI", () => {
    kpiCard("Readiness correlation");
    expect(screen.getByTestId("kpi-value")).toHaveTextContent("80");
    expect(screen.getByTestId("kpi-label")).toHaveTextContent("Average readiness");
  });

  it("does not repeat the title as a subtitle", () => {
    kpiCard("Share of Voice", makeSpec());
    expect(screen.queryByTestId("kpi-label")).toBeNull();
    expect(screen.getByTestId("kpi-value")).toHaveTextContent("45.2%");
  });
});

describe("provider comparison", () => {
  const NOTE = "Comparison with the previous period isn't available for this widget.";
  const series = [
    { id: "brand", label: "Acme", points: [{ x: "openai", y: 45.2 }] },
    { id: "competitor:Globex", label: "Globex", points: [{ x: "openai", y: 54.8 }] },
  ];
  const noDelta = makeSpec().kpi_summary.map((k) => ({ ...k, delta: null }));
  const bars = (spec: WidgetSpec, compareRequested = true) =>
    render(
      <WidgetCard
        title="Providers"
        widgetType="provider_bar"
        state={{ spec }}
        compare={compareRequested}
        compareRequested={compareRequested}
      />,
    );

  it("labels every bar and shows no legend without a previous series", () => {
    bars(makeSpec({ series }));
    expect(screen.getByText("Acme")).toBeInTheDocument();
    expect(screen.getByText("Globex")).toBeInTheDocument();
    expect(screen.queryByRole("list", { name: "Comparison legend" })).toBeNull();
    expect(screen.queryByText("Current period bars")).toBeNull();
    // The KPI delta is previous-period data.
    expect(screen.queryByText(NOTE)).toBeNull();
  });

  it("says when a requested comparison is not available", () => {
    bars(makeSpec({ series, kpi_summary: noDelta }));
    expect(screen.getByText(NOTE)).toBeInTheDocument();
    cleanup();
    bars(makeSpec({ series, kpi_summary: noDelta }), false);
    expect(screen.queryByText(NOTE)).toBeNull();
  });

  it("shows a legend when a previous-period series exists", () => {
    bars(
      makeSpec({
        series: [series[0], { id: "previous", label: "Previous period", points: [{ x: "openai", y: 40 }] }],
        kpi_summary: noDelta,
      }),
    );
    expect(screen.getByRole("list", { name: "Comparison legend" })).toHaveTextContent("Previous period");
    expect(screen.queryByText(NOTE)).toBeNull();
  });
});
