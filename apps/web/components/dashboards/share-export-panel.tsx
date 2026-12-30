"use client";

import { useState } from "react";

import { BUTTON, CARD, ErrorNote, KICKER } from "@/components/dashboards/ui";
import { errorMessage, getDashboard, getDashboardData, isWithheld } from "@/lib/api/dashboards";
import { withoutComparison } from "@/lib/dashboards/filters";
import type {
  Dashboard,
  DashboardDataResponse,
  DashboardSummary,
  TableCell,
} from "@/lib/dashboards/types";

export const SHARE_PANEL_ID = "share-and-export";

/** Quote for CSV, and stop spreadsheets from reading a text cell as a formula. */
function csvCell(value: TableCell): string {
  if (value === null) return "";
  let text = String(value);
  if (typeof value === "string" && /^[=+\-@\t\r]/.test(text)) text = `'${text}`;
  return /[",\r\n]/.test(text) ? `"${text.replaceAll('"', '""')}"` : text;
}

/** One line per figure. A withheld widget contributes its status and no data. */
export function dashboardCsv(dashboard: Dashboard, data: DashboardDataResponse): string {
  const titles = new Map(dashboard.widgets.map((w) => [w.id, w.title]));
  const compare = dashboard.global_filters.compare !== "none";
  const lines: TableCell[][] = [["widget", "status", "as_of", "row", "field", "value"]];
  for (const item of data.widgets) {
    const code = item.error?.code;
    const stored = titles.get(item.widget_id) || item.title;
    if (isWithheld(code) || code || !item.widget) {
      lines.push([stored || "Widget", isWithheld(code) ? "withheld" : "error", null, null, null, null]);
      continue;
    }
    const spec = compare ? item.widget : withoutComparison(item.widget);
    const head: TableCell[] = [stored || spec.title, spec.status, spec.freshness.as_of];
    const before = lines.length;
    if (spec.status === "ok") {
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

function download(filename: string, type: string, content: string) {
  const url = URL.createObjectURL(new Blob([content], { type }));
  const anchor = document.createElement("a");
  anchor.href = url;
  anchor.download = filename;
  document.body.append(anchor);
  anchor.click();
  anchor.remove();
  setTimeout(() => URL.revokeObjectURL(url), 0);
}

const slug = (name: string) =>
  name.toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-+|-+$/g, "").slice(0, 60) || "dashboard";

export function ShareExportPanel({
  dashboard,
  canShare,
  onManageLinks,
}: {
  dashboard: DashboardSummary;
  /** Writers may open the share dialog; its own billing locks still apply. */
  canShare: boolean;
  onManageLinks: () => void;
}) {
  const [notice, setNotice] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const path = `/app/dashboards/${dashboard.id}`;
  const url = typeof window === "undefined" ? path : `${window.location.origin}${path}`;

  const copy = async () => {
    try {
      await navigator.clipboard.writeText(url);
      setNotice("Link copied.");
    } catch {
      setNotice("Copying is not available. Select the link and copy it.");
    }
  };

  const exportFile = async (kind: "csv" | "definition") => {
    setBusy(true);
    setError(null);
    setNotice("");
    try {
      const loaded = await getDashboard(dashboard.id);
      const file = `${slug(loaded.name)}.${kind === "csv" ? "csv" : "json"}`;
      if (kind === "csv") {
        download(file, "text/csv;charset=utf-8", dashboardCsv(loaded, await getDashboardData(dashboard.id)));
      } else {
        download(file, "application/json", dashboardDefinition(loaded));
      }
      setNotice(`Downloaded ${file}.`);
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setBusy(false);
    }
  };

  return (
    <section
      id={SHARE_PANEL_ID}
      tabIndex={-1}
      aria-label="Share and export"
      data-testid="share-export-panel"
      className={`${CARD} flex min-w-0 flex-col gap-[14px] p-[20px]`}
    >
      <p className={KICKER}>Share and export</p>
      <h3 className="m-0 break-words font-[family-name:var(--font-body)] text-[15px] font-semibold leading-[1.35]">
        {dashboard.name}
      </h3>
      <div className="flex flex-wrap gap-[24px]">
        <div className="flex min-w-0 flex-[1_1_280px] flex-col gap-[12px]">
          <span className="text-[12px] font-semibold">Who can open it</span>
          <p className="m-0 text-[color:var(--text-muted)]">
            Signed-in members of your organization. Anyone holding a read-only share link can also view it.
          </p>
          <span data-testid="dashboard-link" className="break-all font-[family-name:var(--font-mono)] text-[12px] text-[color:var(--text-muted)]">
            {url}
          </span>
          <div className="flex flex-wrap gap-[8px]">
            <button type="button" className={BUTTON} onClick={() => void copy()}>
              Copy link
            </button>
            {canShare && (
              <button type="button" className={BUTTON} onClick={onManageLinks}>
                Manage read-only links
              </button>
            )}
          </div>
        </div>
        <div className="flex min-w-0 flex-[1_1_280px] flex-col gap-[12px]">
          <span className="text-[12px] font-semibold">Export the current view</span>
          <div className="flex flex-wrap gap-[8px]">
            <button type="button" className={BUTTON} disabled={busy} onClick={() => void exportFile("csv")}>
              CSV data
            </button>
            <button type="button" className={BUTTON} disabled={busy} onClick={() => void exportFile("definition")}>
              Dashboard definition
            </button>
          </div>
          <span className="text-[12px] text-[color:var(--text-muted)]">
            Exports use the date range, domain and provider filter saved on this dashboard.
          </span>
        </div>
      </div>
      {error && <ErrorNote>{error}</ErrorNote>}
      <p role="status" className="m-0">
        {notice}
      </p>
    </section>
  );
}
