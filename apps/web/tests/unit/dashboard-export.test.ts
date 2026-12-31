// Story 69.7 — what the CSV and definition exports contain.

import { describe, expect, it } from "vitest";

import { dashboardCsv, dashboardDefinition } from "@/lib/dashboards/export";
import type { Dashboard, DashboardDataResponse, RenderedWidget } from "@/lib/dashboards/types";

import { makeSpec } from "../component/dashboard-fixtures";

const HEADER = "widget,status,as_of,row,field,value";
const AS_OF = "2026-05-31T09:00:00Z";

function dashboard(titles: string[]): Dashboard {
  return {
    id: "dashboard-1",
    name: "Weekly",
    description: "Review",
    template_id: null,
    global_filters: { window_days: 7 },
    is_pinned: true,
    pinned_at: AS_OF,
    created_by: "creator@example.com",
    updated_by: "editor@example.com",
    created_at: AS_OF,
    updated_at: AS_OF,
    widgets: titles.map((title, i) => ({
      id: `w${i}`,
      recipe_id: "provider_sov_comparison",
      recipe_version: 1,
      params: { window_days: 30 },
      widget_type: "kpi",
      title,
      x: 0,
      y: i * 2,
      w: 6,
      h: 2,
      options: {},
      created_at: AS_OF,
      updated_at: AS_OF,
    })),
  };
}

function data(widgets: Array<Partial<RenderedWidget>>): DashboardDataResponse {
  return {
    dashboard_id: "dashboard-1",
    global_filters: {},
    compare: { requested: "previous_period", applied: "previous_period" },
    widgets: widgets.map((widget, i) => ({
      widget_id: `w${i}`,
      widget_type: "kpi",
      title: null,
      x: 0,
      y: i * 2,
      w: 6,
      h: 2,
      options: {},
      widget: makeSpec(),
      ...widget,
    })),
  };
}

const lines = (csv: string) => csv.trimEnd().split("\r\n");

describe("dashboardCsv", () => {
  it("writes one line per summary figure and table cell", () => {
    expect(lines(dashboardCsv(dashboard(["Visibility"]), data([{}])))).toEqual([
      HEADER,
      `Visibility,ok,${AS_OF},summary,Share of voice,45.2`,
      `Visibility,ok,${AS_OF},1,provider,openai`,
      `Visibility,ok,${AS_OF},1,share_of_voice,45.2`,
    ]);
  });

  it("gives a withheld widget its status and no data, even if a spec came with it", () => {
    for (const code of ["billing_forbidden", "brand_forbidden"]) {
      const csv = dashboardCsv(dashboard(["Credit burn"]), data([{ error: { code } }]));
      expect(lines(csv)).toEqual([HEADER, "Credit burn,withheld,,,,"]);
    }
  });

  it("marks a failed widget as an error without data", () => {
    const csv = dashboardCsv(
      dashboard(["Slow", "Gone"]),
      data([{ error: { code: "recipe_timeout" } }, { widget: null }]),
    );
    expect(lines(csv)).toEqual([HEADER, "Slow,error,,,,", "Gone,error,,,,"]);
  });

  it("neutralizes text that a spreadsheet would read as a formula, but not negative numbers", () => {
    const spec = makeSpec({
      kpi_summary: [],
      table: { columns: ["a", "b", "c", "d", "e"], rows: [["=1+1", "+2", "-3", "@cmd", -4]] },
    });
    const csv = dashboardCsv(dashboard(["=HYPERLINK(1)"]), data([{ widget: spec }]));
    expect(lines(csv).slice(1).map((line) => line.split(","))).toEqual(
      ["'=1+1", "'+2", "'-3", "'@cmd", "-4"].map((value, i) => [
        "'=HYPERLINK(1)",
        "ok",
        AS_OF,
        "1",
        "abcde"[i],
        value,
      ]),
    );
  });

  it("quotes commas, quotes and line breaks", () => {
    const spec = makeSpec({
      kpi_summary: [],
      table: { columns: ["claim"], rows: [['Acme has "no", free tier\nat all']] },
    });
    const csv = dashboardCsv(dashboard(["Claims, open"]), data([{ widget: spec }]));
    expect(csv).toBe(
      `${HEADER}\r\n"Claims, open",ok,${AS_OF},1,claim,"Acme has ""no"", free tier\nat all"\r\n`,
    );
  });
});

describe("dashboardDefinition", () => {
  it("keeps layout and recipe bindings, without identities or results", () => {
    const source = dashboard(["Visibility"]);
    const text = dashboardDefinition(source);
    expect(JSON.parse(text)).toEqual({
      name: "Weekly",
      description: "Review",
      global_filters: { window_days: 7 },
      widgets: [
        {
          recipe_id: "provider_sov_comparison",
          recipe_version: 1,
          widget_type: "kpi",
          title: "Visibility",
          params: { window_days: 30 },
          x: 0,
          y: 0,
          w: 6,
          h: 2,
        },
      ],
    });
    expect(text).not.toMatch(/example\.com|dashboard-1|"w0"/);
  });
});
