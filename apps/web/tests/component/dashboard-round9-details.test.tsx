import { cleanup, render, screen, within } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";

import { ProviderComparisonWidget } from "@/components/dashboards/widgets/provider-comparison";
import { ReadinessScatterWidget } from "@/components/dashboards/widgets/readiness-scatter";
import { TimeSeriesWidget } from "@/components/dashboards/widgets/time-series";
import { WidgetCard } from "@/components/dashboards/widgets/widget-card";
import type { WidgetSpec } from "@/lib/dashboards/types";
import { makeSpec } from "./dashboard-fixtures";

afterEach(cleanup);

const hasAll = (element: Element, classes: string[]) => {
  for (const cls of classes) {
    expect(element.classList.contains(cls), `expected class ${cls} on <${element.tagName.toLowerCase()}>`).toBe(true);
  }
};

const hasNone = (element: Element, classes: string[]) => {
  for (const cls of classes) {
    expect(element.classList.contains(cls), `unexpected class ${cls} on <${element.tagName.toLowerCase()}>`).toBe(false);
  }
};

/** The board's chart axis text: IBM Plex Mono, 11 px, the faint text colour. */
const AXIS_TEXT = ["font-[family-name:var(--font-mono)]", "text-[11px]", "text-[color:var(--text-faint)]"];

const scatter = (overrides: Partial<WidgetSpec> = {}): WidgetSpec =>
  makeSpec({
    recipe_id: "readiness_vs_citation_correlation",
    chart_type: "scatter",
    title: "Readiness versus citation rate",
    axes: {
      x: { field: "readiness_score", label: "Readiness score", type: "number" },
      y: { field: "citation_rate", label: "Citation rate", type: "percent" },
    },
    series: [
      {
        id: "domains",
        label: "Audited domains",
        points: [
          { x: 72, y: 34, domain: "example.com" },
          { x: 88, y: 61, domain: "docs.example.org" },
        ],
      },
    ],
    table: { columns: ["domain", "readiness_score", "citation_rate"], rows: [["example.com", 72, 34]] },
    ...overrides,
  });

const trend = makeSpec({
  chart_type: "line",
  title: "Citation trend",
  series: [{ id: "current", label: "Current period", points: [{ x: 0, y: 11 }, { x: 1, y: 14 }] }],
});

describe("Story 69.7 round 9: readiness scatter follows the board's line chart (D1)", () => {
  it("sets both axis labels in IBM Plex Mono at 11 px in the faint text colour", () => {
    render(<ReadinessScatterWidget spec={scatter()} compare={false} />);
    const y = screen.getByText("Citation rate (0 to 100)");
    const x = screen.getByText("Readiness score (0 to 100)");
    expect(y).toHaveTextContent("Citation rate (0 to 100)");
    expect(x).toHaveTextContent("Readiness score (0 to 100)");
    for (const label of [y, x]) {
      hasAll(label, AXIS_TEXT);
      // The values before round 9: 10 px in the body font, muted.
      hasNone(label, ["text-[length:var(--font-size-xs)]", "text-[color:var(--text-muted)]"]);
    }
    hasAll(x, ["text-right"]);
  });

  it("uses the same axis text classes as the time series axes", () => {
    render(<TimeSeriesWidget spec={trend} compare={false} />);
    const reference = [screen.getByTestId("y-axis"), screen.getByTestId("x-axis")];
    for (const axis of reference) hasAll(axis, AXIS_TEXT);
    cleanup();

    render(<ReadinessScatterWidget spec={scatter()} compare={false} />);
    for (const label of [screen.getByText("Citation rate (0 to 100)"), screen.getByText("Readiness score (0 to 100)")]) {
      hasAll(label, AXIS_TEXT);
    }
  });

  it("draws the two axis lines in the grid line colour the line chart uses", () => {
    const { container } = render(<TimeSeriesWidget spec={trend} compare={false} />);
    expect(container.querySelector("svg[role='img'] line")).toHaveAttribute("stroke", "var(--border)");
    cleanup();

    render(<ReadinessScatterWidget spec={scatter()} compare={false} />);
    const plot = screen.getByRole("img", { name: /audited domains plotted/ });
    hasAll(plot, ["border-b", "border-l", "border-[color:var(--border)]"]);
    hasNone(plot, ["border-[color:var(--border-strong)]"]);
  });

  it("keeps the plot, its points and its text alternative", () => {
    render(<ReadinessScatterWidget spec={scatter()} compare={false} />);
    const plot = screen.getByRole("img", {
      name: "Readiness versus citation rate: 2 audited domains plotted by Readiness score and Citation rate",
    });

    expect(plot).toHaveAttribute("height", "180");
    const points = Array.from(plot.querySelectorAll("circle"));
    expect(points).toHaveLength(2);
    for (const point of points) {
      expect(point).toHaveAttribute("fill", "var(--chart-1)");
      expect(point).toHaveAttribute("r", "5");
    }
    expect(points[0].querySelector("title")).toHaveTextContent("example.com: readiness 72, citation rate 34%");
  });

  it("falls back to the data table when there are no points", () => {
    render(<ReadinessScatterWidget spec={scatter({ series: [] })} compare={false} />);
    expect(screen.queryByRole("img")).toBeNull();
    expect(screen.getByRole("region", { name: "Readiness versus citation rate, scrollable table" })).toBeInTheDocument();
  });

  it("shows the aligned labels on a dashboard card in view and edit mode", () => {
    const edit = { columns: 12, onOp: () => {}, onRemove: () => {}, onDragStart: () => {}, onResizeStart: () => {} };
    for (const controls of [undefined, edit]) {
      render(
        <WidgetCard title="Readiness vs Citation Rate" widgetType="readiness_scatter" state={{ spec: scatter() }} compare={false} edit={controls} />,
      );
      const content = screen.getByTestId("widget-content");
      hasAll(within(content).getByText("Citation rate (0 to 100)"), AXIS_TEXT);
      hasAll(within(content).getByText("Readiness score (0 to 100)"), AXIS_TEXT);
      hasAll(within(content).getByRole("img", { name: /audited domains plotted/ }), ["border-[color:var(--border)]"]);
      expect(screen.getByTestId("widget-kicker")).toHaveTextContent("Readiness scatter");
      cleanup();
    }
  });
});

describe("Story 69.7 round 9: chart text on the other widget types (sweep)", () => {
  const bars = makeSpec();

  it.each([
    ["time series", () => <TimeSeriesWidget spec={trend} compare={false} />],
    ["provider comparison", () => <ProviderComparisonWidget spec={bars} compare={false} />],
    ["readiness scatter", () => <ReadinessScatterWidget spec={scatter()} compare={false} />],
  ])("sets 'Show data table' under a %s chart in the board's 12 px muted legend text", (_name, view) => {
    render(view());
    const summary = screen.getByText("Show data table");
    expect(summary).toHaveTextContent("Show data table");
    // 16.5 px is the line box the line had at 11 px, so no panel grows.
    hasAll(summary, ["text-[12px]", "leading-[16.5px]", "text-[color:var(--text-muted)]"]);
    hasNone(summary, ["text-[length:var(--font-size-sm)]"]);
  });

  it("sets the provider comparison change badge in 12 px mono without growing its line", () => {
    render(<ProviderComparisonWidget spec={bars} compare />);
    const note = screen.getByTestId("provider-comparison-delta");
    hasAll(note, ["text-[12px]", "text-[color:var(--text-muted)]"]);
    const badge = within(note).getByTestId("delta-badge");
    hasAll(badge, ["font-[family-name:var(--font-mono)]", "text-[12px]", "leading-[16.5px]", "border"]);
    hasNone(badge, ["text-[length:var(--font-size-sm)]"]);
  });

  it("keeps the line chart's legend, peak line and axes on the board's chart styles", () => {
    render(<TimeSeriesWidget spec={trend} compare={false} />);
    hasAll(screen.getByTestId("series-legend"), ["text-[12px]", "text-[color:var(--text-muted)]", "gap-[16px]"]);
    hasAll(screen.getByText(/, peak 14$/), AXIS_TEXT);
  });

  it("sets panel state messages in the muted text colour", () => {
    const states = [
      [{ loading: true }, "Loading widget…"],
      [{ spec: makeSpec({ status: "empty", message: "No data matches these parameters." }) }, "No data matches these parameters."],
      [{ spec: makeSpec({ status: "source_unavailable", message: "Not available here." }) }, "Not available here."],
    ] as const;
    for (const [state, text] of states) {
      render(<WidgetCard title="Scatter" widgetType="readiness_scatter" state={state} compare={false} />);
      hasAll(screen.getByText(text), ["text-[color:var(--text-muted)]"]);
      cleanup();
    }
  });
});
