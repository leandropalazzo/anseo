"use client";

// The "PDF report": a print-formatted view of one dashboard. The browser's own
// print dialog saves it as PDF. The print rules are in app/globals.css.

import { useEffect, useRef, type RefObject } from "react";
import { createPortal } from "react-dom";

import { BOARD_BUTTON, BOARD_BUTTON_PRIMARY, DASHBOARD_H2, DASHBOARD_KICKER } from "@/components/dashboards/ui";
import { formatCell, formatValue, humanize, providerLabel } from "@/components/dashboards/widgets/shared";
import { exportItems, type ExportItem } from "@/lib/dashboards/export";
import { WIDGET_TYPES, type Dashboard, type DashboardDataResponse, type GlobalFilters } from "@/lib/dashboards/types";

function filterSummary(filters: GlobalFilters): string {
  return [
    filters.window_days ? `Last ${filters.window_days} days` : "Each widget's own date range",
    filters.end_date ? `ending ${filters.end_date}` : null,
    filters.domain ? `Domain ${filters.domain}` : "All domains",
    filters.providers?.length ? filters.providers.map(providerLabel).join(", ") : "All providers",
    filters.compare === "none" ? "No comparison" : "Compared with the previous period",
  ]
    .filter(Boolean)
    .join(" · ");
}

function ReportBody({ item }: { item: ExportItem }) {
  const { spec, status } = item;
  if (status === "withheld") return <p className="m-0">Widget withheld. Its data is not included.</p>;
  if (!spec) return <p className="m-0">This widget could not be loaded.</p>;
  if (status !== "ok") {
    return (
      <p className="m-0">
        {spec.message ?? (status === "empty" ? "No data matches these parameters." : "The data source for this analysis is not available.")}
      </p>
    );
  }
  return (
    <>
      {spec.kpi_summary.length > 0 && (
        <dl className="m-0 flex flex-wrap gap-x-[24px] gap-y-[8px]">
          {spec.kpi_summary.map((kpi) => (
            <div key={kpi.metric_id}>
              <dt className="text-[color:var(--text-muted)]">{kpi.label}</dt>
              <dd className="tabular-nums m-0 font-[family-name:var(--font-mono)] text-[14px]">
                {formatValue(kpi.value, kpi.unit)}
                {kpi.delta !== null &&
                  ` (${kpi.delta > 0 ? "+" : ""}${formatValue(kpi.delta)}${kpi.unit === "percent" ? " pts" : ""} on the previous period)`}
              </dd>
            </div>
          ))}
        </dl>
      )}
      {spec.table.rows.length > 0 && (
        <table className="w-full border-collapse text-left [overflow-wrap:anywhere]">
          <caption className="sr-only">{item.title}</caption>
          <thead>
            <tr>
              {spec.table.columns.map((column) => (
                <th key={column} scope="col" className="border-b border-[color:var(--border)] px-[6px] py-[4px] font-semibold">
                  {humanize(column)}
                </th>
              ))}
            </tr>
          </thead>
          <tbody>
            {spec.table.rows.map((row, i) => (
              <tr key={i}>
                {row.map((cell, j) => (
                  <td key={j} className="tabular-nums border-b border-[color:var(--hairline)] px-[6px] py-[4px] font-[family-name:var(--font-mono)]">
                    {formatCell(cell)}
                  </td>
                ))}
              </tr>
            ))}
          </tbody>
        </table>
      )}
      <p className="m-0 text-[color:var(--text-muted)]">
        Source: {spec.recipe_id} v{spec.recipe_version} · as of {spec.freshness.as_of ?? "no data"}
      </p>
    </>
  );
}

export function PrintReport({
  dashboard,
  data,
  onClose,
  returnFocus,
}: {
  dashboard: Dashboard;
  data: DashboardDataResponse;
  onClose: () => void;
  /** Focused again on close; the opening button is disabled while data loads. */
  returnFocus?: RefObject<HTMLElement | null>;
}) {
  const ref = useRef<HTMLDivElement>(null);
  const closeRef = useRef(onClose);
  useEffect(() => {
    closeRef.current = onClose;
  }, [onClose]);

  useEffect(() => {
    const node = ref.current;
    if (!node) return undefined;
    const opener = returnFocus?.current ?? null;
    const overflow = document.body.style.overflow;
    // Everything behind the report is out of reach while it is open.
    const behind = Array.from(document.body.children).filter(
      (child): child is HTMLElement => child !== node && child instanceof HTMLElement && !child.inert,
    );
    behind.forEach((child) => (child.inert = true));
    document.body.style.overflow = "hidden";
    node.focus();
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Escape") closeRef.current();
    };
    document.addEventListener("keydown", onKey);
    // Deferred so the report has been painted before the print dialog opens.
    const timer = setTimeout(() => window.print(), 100);
    return () => {
      clearTimeout(timer);
      document.removeEventListener("keydown", onKey);
      behind.forEach((child) => (child.inert = false));
      document.body.style.overflow = overflow;
      opener?.focus();
    };
  }, [returnFocus]);

  const layout = new Map(dashboard.widgets.map((w) => [w.id, w]));
  const items = exportItems(dashboard, data).sort((a, b) => {
    const [first, second] = [layout.get(a.id), layout.get(b.id)];
    return (first?.y ?? 0) - (second?.y ?? 0) || (first?.x ?? 0) - (second?.x ?? 0);
  });

  return createPortal(
    <div
      ref={ref}
      role="dialog"
      aria-modal="true"
      aria-label="PDF report"
      tabIndex={-1}
      data-testid="print-report"
      className="print-report fixed inset-0 z-50 overflow-auto bg-[color:var(--bg)] text-[color:var(--text)]"
    >
      <div className="mx-auto flex max-w-[800px] flex-col gap-[24px] px-[16px] py-[24px]">
        <div className="print-report-actions flex flex-wrap gap-[8px]">
          <button type="button" className={BOARD_BUTTON_PRIMARY} onClick={() => window.print()}>
            Print or save as PDF
          </button>
          <button type="button" className={BOARD_BUTTON} onClick={onClose}>
            Close report
          </button>
        </div>
        <header className="flex flex-col gap-[8px] border-b border-[color:var(--border)] pb-[16px]">
          <p className={DASHBOARD_KICKER}>Citation Intelligence · Dashboard report</p>
          <h1 className={DASHBOARD_H2}>{dashboard.name}</h1>
          {dashboard.description && <p className="m-0">{dashboard.description}</p>}
          <p className="m-0 text-[color:var(--text-muted)]">{filterSummary(dashboard.global_filters)}</p>
        </header>
        {items.length === 0 && <p className="m-0">This dashboard has no widgets.</p>}
        {items.map((item) => (
          <section key={item.id} aria-label={item.title} className="flex min-w-0 flex-col gap-[8px]">
            <p className={DASHBOARD_KICKER}>{WIDGET_TYPES.find((t) => t.type === item.widgetType)?.label}</p>
            <h2 className="m-0 break-words font-[family-name:var(--font-body)] text-[15px] font-semibold">{item.title}</h2>
            <ReportBody item={item} />
          </section>
        ))}
      </div>
    </div>,
    document.body,
  );
}
