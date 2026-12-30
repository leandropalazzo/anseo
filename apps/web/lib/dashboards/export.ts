// What the dashboard exports contain: the CSV file, the definition file and the
// printed report all read from here.

import { isWithheld } from "@/lib/api/dashboards";
import { withoutComparison } from "@/lib/dashboards/filters";
import type {
  Dashboard,
  DashboardDataResponse,
  TableCell,
  WidgetSpec,
  WidgetType,
} from "@/lib/dashboards/types";

export interface ExportItem {
  id: string;
  title: string;
  widgetType: WidgetType;
  status: "withheld" | "error" | WidgetSpec["status"];
  /** Null for a withheld or failed widget, even if a spec came with it. */
  spec: WidgetSpec | null;
}

export function exportItems(dashboard: Dashboard, data: DashboardDataResponse): ExportItem[] {
  const titles = new Map(dashboard.widgets.map((w) => [w.id, w.title]));
  const compare = dashboard.global_filters.compare !== "none";
  return data.widgets.map((item): ExportItem => {
    const base = { id: item.widget_id, widgetType: item.widget_type };
    const code = item.error?.code;
    const stored = titles.get(item.widget_id) || item.title;
    if (isWithheld(code) || code || !item.widget) {
      return { ...base, title: stored || "Widget", status: isWithheld(code) ? "withheld" : "error", spec: null };
    }
    const spec = compare ? item.widget : withoutComparison(item.widget);
    return { ...base, title: stored || spec.title, status: spec.status, spec };
  });
}

/** Quote for CSV, and stop spreadsheets from reading a text cell as a formula. */
function csvCell(value: TableCell): string {
  if (value === null) return "";
  let text = String(value);
  if (typeof value === "string" && /^[=+\-@\t\r]/.test(text)) text = `'${text}`;
  return /[",\r\n]/.test(text) ? `"${text.replaceAll('"', '""')}"` : text;
}

/** One line per figure. A withheld widget contributes its status and no data. */
export function dashboardCsv(dashboard: Dashboard, data: DashboardDataResponse): string {
  const lines: TableCell[][] = [["widget", "status", "as_of", "row", "field", "value"]];
  for (const { title, status, spec } of exportItems(dashboard, data)) {
    if (!spec) {
      lines.push([title, status, null, null, null, null]);
      continue;
    }
    const head: TableCell[] = [title, status, spec.freshness.as_of];
    const before = lines.length;
    if (status === "ok") {
      for (const kpi of spec.kpi_summary) lines.push([...head, "summary", kpi.label, kpi.value]);
      spec.table.rows.forEach((row, i) =>
        row.forEach((cell, j) => lines.push([...head, i + 1, spec.table.columns[j], cell])),
      );
    }
    if (lines.length === before) lines.push([...head, null, null, null]);
  }
  return lines.map((line) => line.map(csvCell).join(",")).join("\r\n") + "\r\n";
}

/** The dashboard's layout and recipe bindings, without results or identities. */
export function dashboardDefinition(dashboard: Dashboard): string {
  const { name, description, global_filters } = dashboard;
  const widgets = dashboard.widgets.map(
    ({ recipe_id, recipe_version, widget_type, title, params, x, y, w, h }) => ({
      recipe_id, recipe_version, widget_type, title, params, x, y, w, h,
    }),
  );
  return JSON.stringify({ name, description, global_filters, widgets }, null, 2);
}
