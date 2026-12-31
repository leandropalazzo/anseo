import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { AddWidgetDialog } from "@/components/dashboards/add-widget-dialog";
import { AskDrawer } from "@/components/dashboards/ask-drawer";
import { DashboardLibrary } from "@/components/dashboards/dashboard-library";
import { GlobalFilterBar } from "@/components/dashboards/global-filter-bar";
import { ParamEditor } from "@/components/dashboards/param-editor";
import { ClaimGapListWidget } from "@/components/dashboards/widgets/claim-gap-list";
import { ProviderComparisonWidget } from "@/components/dashboards/widgets/provider-comparison";
import { DataTable } from "@/components/dashboards/widgets/shared";
import { TimeSeriesWidget } from "@/components/dashboards/widgets/time-series";
import { WidgetCard } from "@/components/dashboards/widgets/widget-card";
import type { RecipeDetail, WidgetSpec } from "@/lib/dashboards/types";
import { makeSpec, RECIPE } from "./dashboard-fixtures";

vi.mock("next/navigation", () => ({ useRouter: () => ({ push: vi.fn() }) }));

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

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

const json = (status: number, body: unknown) => new Response(JSON.stringify(body), { status });

/** The class that cancels the edge-to-edge margin outside a padded container. */
const STAY_INSIDE = "[&:not([data-table-bleed]_*)]:mx-0";
const BLEED = "[data-table-bleed]";

const tableSpec = (): WidgetSpec =>
  makeSpec({
    chart_type: "table",
    title: "Citation source domain gaps",
    series: [],
    table: { columns: ["domain", "total"], rows: [["news.example.net", 11]] },
  });

/** Recipe reads answer with RECIPE; a recipe run answers with `spec`. */
function recipeApi(spec: WidgetSpec) {
  vi.stubGlobal("fetch", async (path: string) => {
    if (path.endsWith("/run")) return json(200, spec);
    if (path.startsWith("/api/analytics/recipes/")) return json(200, RECIPE);
    return json(200, {
      catalog_version: "1.0.0",
      recipes: [{ recipe_id: RECIPE.recipe_id, version: 1, title: RECIPE.title, description: "d", matched_topics: [] }],
    });
  });
}

describe("Story 69.7 round 7: data table edges (D1)", () => {
  const table = { columns: ["provider", "share_of_voice"], rows: [["openai", 45.2]] };

  it("cancels the edge-to-edge margin unless a padded container opts in", () => {
    render(<DataTable table={table} caption="Share of voice" />);
    const region = screen.getByRole("region", { name: "Share of voice, scrollable table" });
    hasAll(region, [STAY_INSIDE]);
    // Rendered on its own there is no opted-in container, so it stays inside.
    expect(region.closest(BLEED)).toBeNull();
  });

  async function runInAskDrawer(spec: WidgetSpec) {
    recipeApi(spec);
    render(<AskDrawer open onClose={() => {}} canWrite />);
    fireEvent.click(screen.getByRole("button", { name: "Browse governed recipes" }));
    fireEvent.click(await screen.findByRole("button", { name: /Share of voice by provider/ }));
    fireEvent.click(await screen.findByRole("button", { name: "Run recipe" }));
    return within(await screen.findByTestId("widget-preview"));
  }

  it("keeps a table result inside the Ask drawer's recipe card", async () => {
    const preview = await runInAskDrawer(tableSpec());
    const region = preview.getByRole("region", { name: "Citation source domain gaps, scrollable table" });
    hasAll(region, [STAY_INSIDE]);
    expect(region.closest(BLEED)).toBeNull();
    // The card's own padding is 10 px, which the 20 px margin would overrun.
    hasAll(screen.getByTestId("recipe-panel"), ["p-[10px]"]);
  });

  it("keeps the 'Show data table' section inside the Ask drawer's recipe card", async () => {
    const preview = await runInAskDrawer(makeSpec());
    const region = preview.getByRole("region", { name: /data, scrollable table$/ });
    hasAll(region, [STAY_INSIDE]);
    expect(region.closest(BLEED)).toBeNull();
  });

  it("opts a dashboard card's padded content in, in view and edit mode", () => {
    const edit = { columns: 6, onOp: () => {}, onRemove: () => {}, onDragStart: () => {}, onResizeStart: () => {} };
    for (const [controls, padding] of [[undefined, "px-[20px]"], [edit, "px-[14px]"]] as const) {
      render(<WidgetCard title="Matrix" widgetType="citation_matrix" state={{ spec: tableSpec() }} compare={false} edit={controls} />);
      const content = screen.getByTestId("widget-content");
      const region = within(content).getByRole("region", { name: /scrollable table$/ });
      expect(region.closest(BLEED)).toBe(content);
      // The container's padding is the margin the table cancels.
      hasAll(content, [padding]);
      hasAll(region, [controls ? "[[data-edit]_&]:-mx-[14px]" : "-mx-[20px]"]);
      cleanup();
    }
  });

  it("opts the Add panel preview in, whose card has 20 px padding", async () => {
    recipeApi(tableSpec());
    render(<AddWidgetDialog open dashboardId="d1" onClose={() => {}} onAdded={() => {}} />);
    fireEvent.click(await screen.findByRole("button", { name: /Share of voice by provider/ }));
    const body = await screen.findByTestId("add-widget-preview-body");
    const region = within(body).getByRole("region", { name: /scrollable table$/ });
    expect(region.closest(BLEED)).toBe(body);
    hasAll(body.parentElement as HTMLElement, ["p-[20px]"]);
  });
});

describe("Story 69.7 round 7: comparison table panel spacing", () => {
  it("puts 8 px around the title of a table panel and 14 px on other panels", () => {
    render(<WidgetCard title="Matrix" widgetType="citation_matrix" state={{ spec: tableSpec() }} compare={false} />);
    hasAll(screen.getByRole("banner"), ["gap-[8px]"]);
    hasAll(screen.getByTestId("widget-content"), ["pt-[8px]"]);
    cleanup();

    render(<WidgetCard title="Bars" widgetType="provider_bar" state={{ spec: makeSpec() }} compare={false} />);
    hasAll(screen.getByRole("banner"), ["gap-[14px]"]);
    hasAll(screen.getByTestId("widget-content"), ["pt-[14px]"]);
  });
});

describe("Story 69.7 round 7: library sections and template text (D2, D5)", () => {
  function libraryApi() {
    vi.stubGlobal("fetch", async (path: string) => {
      if (path === "/api/dashboard-templates") {
        return json(200, {
          templates: [
            { template_id: "executive_overview", version: 1, name: "Executive Overview", description: "Share of voice, citations and readiness at a glance.", widgets: [] },
          ],
        });
      }
      return json(200, {
        dashboards: [
          {
            id: "d1",
            name: "Board one",
            description: "A described board",
            template_id: null,
            global_filters: {},
            is_pinned: false,
            pinned_at: null,
            created_by: null,
            updated_by: null,
            created_at: "2026-05-01T00:00:00Z",
            updated_at: "2026-12-27T00:00:00Z",
            widget_count: 3,
          },
        ],
        permissions: { can_write: true, can_view_billing: true, can_share: true, can_duplicate: true },
      });
    });
  }

  it.each([
    ["Your dashboards", "Your dashboards", "Made by your team"],
    ["Start from template", "Starter templates", "Begin with a proven layout"],
  ])("groups the %s kicker and headline 12 px apart, 20 px before the content", async (name, kicker, headline) => {
    libraryApi();
    render(<DashboardLibrary />);
    await screen.findByTestId("template-executive_overview");
    const section = screen.getByRole("region", { name });
    hasAll(section, ["flex", "flex-col", "gap-[20px]"]);
    hasNone(section, ["gap-[10px]"]);

    const heading = section.firstElementChild as HTMLElement;
    hasAll(heading, ["flex", "flex-col", "gap-[12px]"]);
    expect(Array.from(heading.children).map((child) => child.textContent)).toEqual([kicker, headline]);
    // The kicker and headline are no longer separate items of the section.
    expect(within(section).getByText(kicker).parentElement).toBe(heading);
    expect(within(section).getByRole("heading", { level: 2, name: headline }).parentElement).toBe(heading);
  });

  it("sets the template text at 13 px with 1.55 line height, with the API's copy", async () => {
    libraryApi();
    render(<DashboardLibrary />);
    const card = await screen.findByTestId("template-executive_overview");
    const text = within(card).getByText("Share of voice, citations and readiness at a glance.");
    hasAll(text, ["text-[13px]", "leading-[1.55]", "text-[color:var(--text-muted)]", "max-w-[68ch]"]);
  });

  it("sets the card meta line in the board's faint note colour", async () => {
    libraryApi();
    render(<DashboardLibrary />);
    const meta = await screen.findByTestId("dashboard-meta");
    expect(meta).toHaveTextContent("3 panels · edited 27 Dec");
    hasAll(meta, ["text-[12px]", "text-[color:var(--text-faint)]"]);
  });

  it("gives the small card buttons the board's 11 px side padding", async () => {
    libraryApi();
    render(<DashboardLibrary />);
    const open = await screen.findByRole("link", { name: "Open Board one" });
    hasAll(open, ["px-[11px]", "min-h-[44px]", "text-[12px]"]);
    hasNone(open, ["px-[16px]"]);
    hasAll(screen.getByRole("button", { name: "Delete Board one" }), ["px-[11px]"]);
    // Full-size buttons keep 16 px.
    hasAll(screen.getByRole("button", { name: "Use template Executive Overview" }), ["px-[16px]"]);
  });
});

describe("Story 69.7 round 7: claim gap status pills (D3)", () => {
  const spec = makeSpec({
    chart_type: "list",
    table: {
      columns: ["claim", "provider", "support", "fact_key"],
      rows: [
        ["Acme has no free tier.", "openai", "contradicted", "pricing"],
        ["Acme supports SSO.", "anthropic", "unsupported", null],
        ["Acme is SOC 2 audited.", "gemini", "supported", null],
        ["Acme ships weekly.", "gemini", "pending_review", null],
      ],
    },
  });

  it("uses the board's pill: 12 px mono, 3 px by 8 px padding, rounded", () => {
    render(<ClaimGapListWidget spec={spec} compare={false} />);
    const pills = screen.getAllByTestId("claim-status");
    expect(pills).toHaveLength(4);
    for (const pill of pills) {
      hasAll(pill, [
        "font-[family-name:var(--font-mono)]",
        "text-[12px]",
        "leading-[1.4]",
        "px-[8px]",
        "py-[3px]",
        "rounded-[var(--radius-sm)]",
        "border",
      ]);
      // The shared pill's 10 px text, 1 px by 6 px padding and square corners.
      hasNone(pill, ["text-[length:var(--font-size-xs)]", "px-[6px]", "py-[1px]", "rounded-none"]);
    }
  });

  it.each([
    ["Contradicted", "--danger"],
    ["Unsupported", "--warn"],
    ["Supported", "--ok"],
  ])("colours %s with the %s tone as text, a 12 percent tint and a 40 percent border", (label, token) => {
    render(<ClaimGapListWidget spec={spec} compare={false} />);
    hasAll(screen.getByText(label), [
      `text-[color:var(${token})]`,
      `bg-[color:color-mix(in_oklch,var(${token})_12%,transparent)]`,
      `border-[color:color-mix(in_oklch,var(${token})_40%,transparent)]`,
    ]);
  });

  it("falls back to the neutral board pill for an unknown status", () => {
    render(<ClaimGapListWidget spec={spec} compare={false} />);
    const pill = screen.getByText("Pending review");
    expect(pill).toHaveAttribute("data-tone", "neutral");
    hasAll(pill, ["text-[color:var(--text-muted)]", "border-[color:var(--border)]", "text-[12px]"]);
  });

  it("leaves 14 px under each item: 12 px padding and a 2 px list gap", () => {
    render(<ClaimGapListWidget spec={spec} compare={false} />);
    hasAll(screen.getByRole("list"), ["flex", "flex-col", "gap-[2px]"]);
  });
});

describe("Story 69.7 round 7: chart details (D4)", () => {
  const trend = makeSpec({
    chart_type: "line",
    title: "Citation trend",
    series: [
      { id: "current", label: "Current period", points: [{ x: 0, y: 11 }, { x: 1, y: 14 }, { x: 2, y: 13 }] },
      { id: "previous", label: "Previous period", points: [{ x: 0, y: 15 }, { x: 1, y: 16 }, { x: 2, y: 18 }] },
    ],
  });

  it("draws the current period at 2.5 px and the previous period at 1.5 px dashed", () => {
    const { container } = render(<TimeSeriesWidget spec={trend} compare />);
    const [current, previous] = Array.from(container.querySelectorAll("polyline"));
    expect(current).toHaveAttribute("stroke-width", "2.5");
    expect(previous).toHaveAttribute("stroke-width", "1.5");
    expect(previous).toHaveAttribute("stroke-dasharray", "5 5");
    expect(previous).toHaveAttribute("stroke", "var(--text-faint)");
  });

  it("sets the legend at 12 px muted with 16 px gaps and the axes at 11 px mono faint", () => {
    const { container } = render(<TimeSeriesWidget spec={trend} compare />);
    hasAll(screen.getByTestId("series-legend"), ["text-[12px]", "text-[color:var(--text-muted)]", "gap-[16px]", "mb-[14px]"]);
    for (const axis of [screen.getByTestId("y-axis"), screen.getByTestId("x-axis")]) {
      hasAll(axis, ["font-[family-name:var(--font-mono)]", "text-[11px]", "text-[color:var(--text-faint)]"]);
    }
    const grid = container.querySelector("svg[role='img'] line");
    expect(grid).toHaveAttribute("stroke", "var(--border)");
  });

  const bars = makeSpec({
    series: [
      { id: "brand", label: "Acme", points: [{ x: "openai", y: 45.2 }, { x: "anthropic", y: 46.2 }] },
      { id: "competitor:Globex", label: "Globex", points: [{ x: "openai", y: 54.8 }, { x: "anthropic", y: 53.8 }] },
    ],
  });

  it("draws 22 px square-ended bars", () => {
    render(<ProviderComparisonWidget spec={bars} compare={false} />);
    const charts = screen.getAllByRole("img");
    expect(charts).toHaveLength(4);
    for (const chart of charts) {
      expect(chart).toHaveAttribute("height", "22");
      for (const rect of Array.from(chart.querySelectorAll("rect"))) {
        expect(rect).toHaveAttribute("height", "22");
        expect(rect).not.toHaveAttribute("rx");
      }
    }
  });

  it("lays the rows out on one grid in 13 px text: label of 88 px or more, bar, value of 48 px or more, 12 px apart", () => {
    render(<ProviderComparisonWidget spec={bars} compare={false} />);
    const grid = screen.getByTestId("provider-bars");
    hasAll(grid, ["grid", "grid-cols-[fit-content(40%)_minmax(0,1fr)_max-content]", "gap-x-[12px]", "items-center", "text-[13px]"]);
    const rows = screen.getAllByTestId("provider-bar-row");
    expect(rows).toHaveLength(4);
    for (const row of rows) {
      // Row wrappers do not make boxes, so every cell is an item of the one grid.
      hasAll(row, ["contents"]);
      hasAll(row.parentElement as HTMLElement, ["contents"]);
      expect(row.parentElement?.parentElement).toBe(grid);
      const [label, chart, value] = Array.from(row.children);
      hasAll(label, ["min-w-[88px]"]);
      hasNone(label, ["text-[color:var(--text-muted)]"]);
      expect(chart.tagName.toLowerCase()).toBe("svg");
      hasAll(value, ["min-w-[48px]", "font-[family-name:var(--font-mono)]", "tabular-nums"]);
    }
  });

  it("sets the comparison legend at 12 px muted with 16 px gaps and 10 px swatches", () => {
    const withPrevious = makeSpec({
      series: [
        { id: "brand", label: "Acme", points: [{ x: "openai", y: 45.2 }] },
        { id: "previous", label: "Previous period", points: [{ x: "openai", y: 42.7 }] },
      ],
    });
    render(<ProviderComparisonWidget spec={withPrevious} compare />);
    const legend = screen.getByRole("list", { name: "Comparison legend" });
    hasAll(legend, ["text-[12px]", "text-[color:var(--text-muted)]", "gap-[16px]", "mb-[14px]"]);
    for (const item of within(legend).getAllByRole("listitem")) {
      hasAll(item.firstElementChild as HTMLElement, ["h-[10px]", "w-[10px]", "rounded-[2px]"]);
    }
  });
});

describe("Story 69.7 round 7: form controls (D6)", () => {
  const recipe: RecipeDetail = {
    ...RECIPE,
    parameter_schema: {
      ...RECIPE.parameter_schema,
      properties: {
        ...RECIPE.parameter_schema.properties,
        providers: { type: "array", items: { type: "string", enum: ["openai", "anthropic"] } },
      },
    },
  };

  it("fills an unselected Add panel provider toggle with the tinted button fill and a selected one with the accent", () => {
    render(<ParamEditor recipe={recipe} value={{ providers: ["anthropic"] }} onChange={() => {}} board />);
    const off = screen.getByRole("checkbox", { name: "OpenAI" }).closest("label") as HTMLElement;
    hasAll(off, ["bg-[color:var(--bg-elev-2)]", "border-[color:var(--border)]", "text-[color:var(--text)]", "min-h-[44px]"]);
    hasNone(off, ["bg-[color:var(--bg-elev)]"]);

    const on = screen.getByRole("checkbox", { name: "Anthropic" }).closest("label") as HTMLElement;
    hasAll(on, ["bg-[color:var(--accent)]", "border-[color:var(--accent)]", "text-[color:var(--accent-ink)]"]);
    hasNone(on, ["bg-[color:var(--bg-elev-2)]"]);
  });

  it("puts 20 px between the filter controls and between the filter rows", () => {
    render(<GlobalFilterBar value={{}} saved={{}} canSave onChange={() => {}} onSave={() => {}} />);
    const controls = screen.getByTestId("filter-controls");
    hasAll(controls, ["flex", "flex-wrap", "items-end", "gap-[20px]"]);
    hasNone(controls, ["gap-[12px]"]);
    const bar = screen.getByRole("region", { name: "Global filters" });
    hasAll(bar, ["gap-[20px]"]);
    hasNone(bar, ["gap-[12px]"]);
    // The date range, the domain form and the compare select are its items.
    expect(screen.getByRole("group", { name: "Date range" }).parentElement).toBe(controls);
    expect(screen.getByRole("combobox", { name: "Compare" }).closest("label")?.parentElement).toBe(controls);
  });

  it("keeps the stronger border on text fields and selects", () => {
    render(<GlobalFilterBar value={{}} saved={{}} canSave onChange={() => {}} onSave={() => {}} />);
    hasAll(screen.getByRole("combobox", { name: "Compare" }), ["border-[color:var(--border-strong)]", "min-h-[44px]"]);
  });
});

describe("Story 69.7 round 7: edit layout details", () => {
  const edit = { columns: 6, onOp: () => {}, onRemove: () => {}, onDragStart: () => {}, onResizeStart: () => {} };

  it("sets the size label at 12 px mono faint and the panel title at 14 px while editing", () => {
    render(<WidgetCard title="Editing" widgetType="provider_bar" state={{ spec: makeSpec() }} compare={false} edit={edit} />);
    const size = screen.getByTestId("widget-size");
    expect(size).toHaveTextContent("6 of 12");
    hasAll(size, ["font-[family-name:var(--font-mono)]", "text-[12px]", "text-[color:var(--text-faint)]"]);
    hasAll(screen.getByRole("heading", { level: 2, name: "Editing" }), ["text-[14px]", "font-semibold"]);
    cleanup();

    render(<WidgetCard title="Viewing" widgetType="provider_bar" state={{ spec: makeSpec() }} compare={false} />);
    hasAll(screen.getByRole("heading", { level: 2, name: "Viewing" }), ["text-[15px]", "font-semibold"]);
  });

  it("insets the resize grip 4 px from the corner", () => {
    render(<WidgetCard title="Editing" widgetType="provider_bar" state={{ spec: makeSpec() }} compare={false} edit={edit} />);
    const grip = screen.getByTestId("resize-handle");
    hasAll(grip, ["bottom-[4px]", "right-[4px]", "h-[18px]", "w-[18px]"]);
    hasNone(grip, ["bottom-0", "right-0"]);
  });
});
