import { readFileSync } from "node:fs";
import path from "node:path";

import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { AddWidgetDialog } from "@/components/dashboards/add-widget-dialog";
import { DashboardLibrary } from "@/components/dashboards/dashboard-library";
import { DashboardWorkspace } from "@/components/dashboards/dashboard-workspace";
import { ShareExportPanel } from "@/components/dashboards/share-export-panel";
import { BOARD_BUTTON, BOARD_BUTTON_PRIMARY, BOARD_BUTTON_SMALL, DASHBOARD_PAGE } from "@/components/dashboards/ui";
import { ClaimGapListWidget } from "@/components/dashboards/widgets/claim-gap-list";
import { KpiStatWidget } from "@/components/dashboards/widgets/kpi-stat";
import { DataTable } from "@/components/dashboards/widgets/shared";
import { WidgetCard } from "@/components/dashboards/widgets/widget-card";
import type { DashboardSummary } from "@/lib/dashboards/types";
import { makeSpec } from "./dashboard-fixtures";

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

const BOARD = {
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
};

const PERMISSIONS = { can_write: true, can_view_billing: true, can_share: true, can_duplicate: true };

function libraryApi() {
  vi.stubGlobal("fetch", async (url: string) => {
    if (url === "/api/dashboard-templates") {
      return json(200, {
        templates: [
          { template_id: "executive_overview", version: 1, name: "Executive Overview", description: "Share of voice at a glance.", widgets: [] },
        ],
      });
    }
    return json(200, { dashboards: [{ ...BOARD, widget_count: 3 }], permissions: PERMISSIONS });
  });
}

function workspaceApi() {
  vi.stubGlobal("fetch", async (url: string) => {
    if (url === "/api/dashboards") return json(200, { dashboards: [{ ...BOARD, widget_count: 0 }], permissions: PERMISSIONS });
    if (url.endsWith("/data")) return json(200, { widgets: [] });
    return json(200, { ...BOARD, widgets: [], permissions: PERMISSIONS });
  });
}

/** What the page root adds to the shared shell's padding, by breakpoint. */
const PAGE_CLASSES = ["-mx-[4px]", "pt-[4px]", "min-[901px]:mx-0", "min-[901px]:px-[28px]", "min-[901px]:pt-[20px]"];

describe("Story 69.7 round 8: page padding (D1)", () => {
  it("adds up to the boards' 40 px and 48 px with the shell's 20 px, and 24 px and 16 px on phones", () => {
    // The page classes are only right while the shared shell gives 20 px.
    const shell = readFileSync(path.resolve(process.cwd(), "components/shell/app-shell.tsx"), "utf8");
    expect(shell).toContain('className="min-w-0 flex-1 px-[20px] pb-[60px] pt-[20px]"');
    hasAll(Object.assign(document.createElement("div"), { className: DASHBOARD_PAGE }), PAGE_CLASSES);

    // The value at the end of a class, after any breakpoint prefix.
    const px = (cls: string) => Number(/\[(\d+)px\]$/.exec(cls)?.[1]);
    const shellPadding = 20;
    // Desktop: 20 + 20 above and 20 + 28 at each side.
    expect(shellPadding + px("min-[901px]:pt-[20px]")).toBe(40);
    expect(shellPadding + px("min-[901px]:px-[28px]")).toBe(48);
    // Up to 900 px wide: 20 + 4 above and 20 - 4 at each side.
    expect(shellPadding + px("pt-[4px]")).toBe(24);
    expect(shellPadding - px("-mx-[4px]")).toBe(16);
  });

  it("applies the page padding on the library", async () => {
    libraryApi();
    render(<DashboardLibrary />);
    await screen.findByTestId("dashboard-card");
    hasAll(screen.getByTestId("dashboards-page"), [...PAGE_CLASSES, "gap-[32px]"]);
  });

  it("applies the page padding on the dashboard view, loading and loaded", async () => {
    workspaceApi();
    render(<DashboardWorkspace dashboardId="d1" />);
    // First render: the loading state.
    hasAll(screen.getByTestId("dashboard-workspace"), PAGE_CLASSES);
    await screen.findByRole("button", { name: "Edit layout" });
    hasAll(screen.getByTestId("dashboard-workspace"), [...PAGE_CLASSES, "gap-[32px]"]);
  });

  it("removes the app's letter spacing on both pages, as the boards have none", async () => {
    libraryApi();
    render(<DashboardLibrary />);
    await screen.findByTestId("dashboard-card");
    hasAll(screen.getByTestId("dashboards-page"), ["tracking-[0em]"]);
  });
});

describe("Story 69.7 round 8: edit-mode panel spacing (D2)", () => {
  const edit = { columns: 6, onOp: () => {}, onRemove: () => {}, onDragStart: () => {}, onResizeStart: () => {} };

  it("gives the lineage footer the edit panel's 14 px side padding, and 20 px in view mode", () => {
    render(<WidgetCard title="Editing" widgetType="provider_bar" state={{ spec: makeSpec() }} compare={false} edit={edit} />);
    const footer = screen.getByTestId("widget-footer");
    expect(within(footer).getByTestId("lineage-badge")).toBeInTheDocument();
    hasAll(footer, ["px-[14px]"]);
    hasNone(footer, ["px-[20px]"]);
    // Header, body and footer share one side padding, so "Lineage" lines up.
    hasAll(screen.getByRole("banner"), ["px-[14px]"]);
    hasAll(screen.getByTestId("widget-content"), ["px-[14px]"]);
    cleanup();

    render(<WidgetCard title="Viewing" widgetType="provider_bar" state={{ spec: makeSpec() }} compare={false} />);
    hasAll(screen.getByTestId("widget-footer"), ["px-[20px]"]);
    hasNone(screen.getByTestId("widget-footer"), ["px-[14px]"]);
  });

  it.each(["time_series", "provider_bar", "citation_matrix", "readiness_scatter", "claim_gap_list"] as const)(
    "puts 12 px between the title row and the body of an edit-mode %s panel",
    (widgetType) => {
      render(<WidgetCard title="Editing" widgetType={widgetType} state={{ spec: makeSpec() }} compare={false} edit={edit} />);
      const content = screen.getByTestId("widget-content");
      hasAll(content, ["pt-[12px]"]);
      hasNone(content, ["pt-[4px]"]);
    },
  );

  it("keeps the tighter 4 px on a two-row KPI card while editing", () => {
    render(<WidgetCard title="Share of voice" widgetType="kpi" state={{ spec: makeSpec() }} compare={false} edit={edit} />);
    const content = screen.getByTestId("widget-content");
    hasAll(content, ["pt-[4px]"]);
    hasNone(content, ["pt-[12px]"]);
  });

  it("leaves view-mode panel spacing as it was", () => {
    render(<WidgetCard title="Viewing" widgetType="provider_bar" state={{ spec: makeSpec() }} compare={false} />);
    hasAll(screen.getByTestId("widget-content"), ["pt-[14px]", "px-[20px]"]);
  });
});

describe("Story 69.7 round 8: library details (D3)", () => {
  const summary: DashboardSummary = { ...BOARD, widget_count: 3 } as DashboardSummary;

  it("keeps the empty status region mounted but out of the layout", () => {
    render(<ShareExportPanel dashboard={summary} canShare onManageLinks={() => {}} />);
    const panel = screen.getByTestId("share-export-panel");
    const status = within(panel).getByRole("status");
    expect(status).toBeEmptyDOMElement();
    // `sr-only` is absolutely positioned, so the panel's 14 px gap skips it.
    hasAll(status, ["sr-only"]);
    hasNone(status, ["m-0"]);
    hasAll(panel, ["flex", "flex-col", "gap-[14px]", "p-[20px]"]);
  });

  it("puts the status region back in the layout once it has a notice", async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    vi.stubGlobal("navigator", { ...navigator, clipboard: { writeText } });
    render(<ShareExportPanel dashboard={summary} canShare onManageLinks={() => {}} />);
    const status = screen.getByRole("status");
    fireEvent.click(screen.getByRole("button", { name: "Copy link" }));
    await waitFor(() => expect(status).toHaveTextContent("Link copied."));
    // The same element, so the announcement comes from a region that already existed.
    expect(screen.getByRole("status")).toBe(status);
    hasAll(status, ["m-0"]);
    hasNone(status, ["sr-only"]);
  });

  it("does the same in view mode", async () => {
    workspaceApi();
    render(<DashboardWorkspace dashboardId="d1" />);
    fireEvent.click(await screen.findByRole("button", { name: "Share or export" }));
    const panel = screen.getByRole("region", { name: "Share and export" });
    hasAll(within(panel).getByTestId("share-export-status"), ["sr-only"]);
  });

  it("renders the plus and the label of '+ New dashboard' in one element with a word space", async () => {
    libraryApi();
    render(<DashboardLibrary />);
    const button = await screen.findByRole("button", { name: "New dashboard" });
    // One flex item: the button's 8 px gap cannot fall between the plus and the label.
    hasAll(button, ["inline-flex", "gap-[8px]"]);
    expect(button.childNodes).toHaveLength(1);
    const label = within(button).getByTestId("new-dashboard-label");
    expect(label.parentElement).toBe(button);
    expect(label.textContent).toBe("+ New dashboard");
    // The plus stays hidden from assistive technology.
    expect(label.firstElementChild).toHaveAttribute("aria-hidden", "true");
    expect(label.firstElementChild?.textContent).toBe("+ ");
  });
});

describe("Story 69.7 round 8: sweep of the same kinds of difference", () => {
  it("sets the page headline and the section headlines at the design system's 1.08 line height", async () => {
    libraryApi();
    render(<DashboardLibrary />);
    await screen.findByTestId("template-executive_overview");
    const h1 = screen.getByRole("heading", { level: 1, name: "Build the view you need" });
    hasAll(h1, ["leading-[1.08]", "text-[30px]", "min-[761px]:text-[48px]", "text-[color:var(--text)]", "text-balance"]);
    hasNone(h1, ["leading-[1.05]"]);
    const h2 = screen.getByRole("heading", { level: 2, name: "Made by your team" });
    hasAll(h2, ["leading-[1.08]", "min-[761px]:text-[36px]", "text-balance"]);
    hasNone(h2, ["leading-[1.1]"]);
  });

  it("gives board buttons the `.btn` padding, line height, single line and disabled opacity", () => {
    const classes = (value: string) => Object.assign(document.createElement("button"), { className: value });
    for (const button of [classes(BOARD_BUTTON), classes(BOARD_BUTTON_PRIMARY)]) {
      hasAll(button, ["px-[16px]", "py-[11px]", "leading-none", "min-h-[44px]", "min-[761px]:whitespace-nowrap", "disabled:opacity-45"]);
      hasNone(button, ["py-[8px]", "disabled:opacity-60"]);
    }
    const small = classes(BOARD_BUTTON_SMALL);
    hasAll(small, ["px-[11px]", "py-[7px]", "leading-none", "min-h-[44px]", "disabled:opacity-45"]);
    hasNone(small, ["py-[8px]", "py-[11px]"]);
    hasAll(classes(BOARD_BUTTON_PRIMARY), ["enabled:hover:opacity-90"]);
  });

  it("puts the add tile one 20 px grid gap under the panels, not a section gap", async () => {
    workspaceApi();
    render(<DashboardWorkspace dashboardId="d1" />);
    fireEvent.click(await screen.findByRole("button", { name: "Edit layout" }));
    const tile = screen.getByTestId("add-panel-tile");
    const panels = screen.getByTestId("dashboard-panels");
    expect(tile.parentElement).toBe(panels);
    expect(tile).toBe(panels.lastElementChild);
    hasAll(panels, ["flex", "flex-col", "gap-[20px]"]);
    // The panels group, not the tile, is the item of the 32 px page column.
    expect(panels.parentElement).toBe(screen.getByTestId("dashboard-workspace"));
  });

  it("puts 16 px between the Add panel drawer's title and its Close button", () => {
    vi.stubGlobal("fetch", async () => json(200, { catalog_version: "1.0.0", recipes: [] }));
    render(<AddWidgetDialog open dashboardId="d1" onClose={() => {}} onAdded={() => {}} />);
    const header = screen.getByRole("button", { name: "Close" }).parentElement as HTMLElement;
    hasAll(header, ["flex", "items-start", "justify-between", "gap-[16px]"]);
    hasNone(header, ["gap-[12px]"]);
  });

  it("sets the catalog tiles at the font's own line height with a 12 px hint", () => {
    vi.stubGlobal("fetch", async () => json(200, { catalog_version: "1.0.0", recipes: [] }));
    render(<AddWidgetDialog open dashboardId="d1" onClose={() => {}} onAdded={() => {}} />);
    const tile = screen.getByRole("radio", { name: /Readiness scatter/ }).closest("label") as HTMLElement;
    hasAll(tile, ["leading-[normal]", "min-h-[72px]", "p-[12px]", "gap-[4px]"]);
    const [, name, hint] = Array.from(tile.children);
    hasAll(name, ["text-[13px]", "font-semibold"]);
    // Set here, not inherited from the app's base size.
    hasAll(hint, ["text-[12px]", "text-[color:var(--text-muted)]"]);
  });

  it("sets the KPI figure without letter spacing and the metric name 6 px above it", () => {
    render(<KpiStatWidget spec={makeSpec()} compare title="A custom title" />);
    const value = screen.getByTestId("kpi-value");
    hasAll(value, ["font-[family-name:var(--font-display)]", "text-[48px]", "leading-none", "tracking-[0em]"]);
    // `font-display` would bring back the headings' -0.01em letter spacing.
    hasNone(value, ["font-display"]);
    hasAll(screen.getByTestId("kpi-label"), ["mb-[6px]", "text-[12px]", "text-[color:var(--text-muted)]"]);
  });

  it("sets table rows, status items and notes at the boards' 1.55 line height", async () => {
    render(<DataTable table={{ columns: ["provider", "share"], rows: [["openai", 45.2]] }} caption="Share" />);
    hasAll(screen.getByRole("table"), ["text-[13px]", "leading-[1.55]"]);
    cleanup();

    const list = makeSpec({ chart_type: "list", table: { columns: ["claim", "support"], rows: [["Acme has no free tier.", "contradicted"]] } });
    render(<ClaimGapListWidget spec={list} compare={false} />);
    hasAll(screen.getByRole("listitem"), ["text-[13px]", "leading-[1.55]"]);
    cleanup();

    libraryApi();
    render(<DashboardLibrary />);
    hasAll(await screen.findByTestId("dashboard-meta"), ["text-[12px]", "leading-[1.55]"]);
    hasAll(screen.getByTestId("dashboard-link"), ["text-[12px]", "leading-[1.55]"]);
    hasAll(screen.getByTestId("export-note"), ["text-[12px]", "leading-[1.55]"]);
  });
});
