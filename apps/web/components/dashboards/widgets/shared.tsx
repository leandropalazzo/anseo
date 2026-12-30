// Formatting and the accessible data table every chart falls back to.

import { resolveProviderIdentity } from "@/lib/provider-colors";
import type { Kpi, TableCell, WidgetSpec, WidgetTable } from "@/lib/dashboards/types";

export interface WidgetViewProps {
  spec: WidgetSpec;
  /** True when a period-over-period comparison applies. */
  compare: boolean;
  /** True unless comparison is switched off; it may still not apply. */
  compareRequested?: boolean;
  /** The comparison the user asked for, so notes can name it. */
  /** The card's title, so a view need not repeat it. */
  title?: string;
}

const number = new Intl.NumberFormat("en-US", { maximumFractionDigits: 2 });

export function formatValue(value: number | null | undefined, unit = ""): string {
  if (value === null || value === undefined) return "—";
  return unit === "percent" ? `${number.format(value)}%` : number.format(value);
}

export function formatCell(cell: TableCell): string {
  if (cell === null) return "—";
  return typeof cell === "number" ? number.format(cell) : String(cell);
}

export function humanize(column: string): string {
  const text = column.replaceAll("_", " ");
  return text.charAt(0).toUpperCase() + text.slice(1);
}

export const providerLabel = (provider: string) => resolveProviderIdentity(provider).label;
export const providerColor = (provider: string) => resolveProviderIdentity(provider).cssVar;

/**
 * `line` is the KPI card's change line under the value. It stays in the muted
 * colour: a KPI carries no sign of whether a rise is good or bad.
 */
export function DeltaBadge({ kpi, variant = "badge" }: { kpi: Kpi; variant?: "badge" | "line" }) {
  if (kpi.delta === null) return null;
  const direction = kpi.delta > 0 ? "up" : kpi.delta < 0 ? "down" : "unchanged";
  const sign = kpi.delta > 0 ? "+" : "";
  const suffix = kpi.unit === "percent" ? " pts" : "";
  return (
    <span
      data-testid="delta-badge"
      className={`tabular-nums items-center gap-[4px] font-[family-name:var(--font-mono)] ${
        variant === "line"
          ? "mt-[2px] flex text-[12px] leading-none text-[color:var(--text-muted)]"
          : "inline-flex rounded-[var(--radius-sm)] border border-[color:var(--border)] px-[6px] text-[length:var(--font-size-sm)] text-[color:var(--text)]"
      }`}
    >
      <span aria-hidden>{direction === "up" ? "▲" : direction === "down" ? "▼" : "■"}</span>
      {sign}
      {number.format(kpi.delta)}
      {suffix}
      <span className="sr-only"> {direction} against the previous period</span>
    </span>
  );
}

export function DataTable({ table, caption }: { table: WidgetTable; caption: string }) {
  return (
    <div
      className="max-w-full overflow-x-auto"
      tabIndex={0}
      role="region"
      aria-label={`${caption}, scrollable table`}
    >
      <table className="w-full border-collapse text-left text-[length:var(--font-size-sm)]">
        <caption className="sr-only">{caption}</caption>
        <thead>
          <tr>
            {table.columns.map((column) => (
              <th
                key={column}
                scope="col"
                className="whitespace-nowrap border-b border-[color:var(--hairline)] px-[8px] py-[4px] font-semibold text-[color:var(--text-muted)]"
              >
                {humanize(column)}
              </th>
            ))}
          </tr>
        </thead>
        <tbody>
          {table.rows.map((row, i) => (
            <tr key={i}>
              {row.map((cell, j) => (
                <td
                  key={j}
                  className="tabular-nums border-b border-[color:var(--hairline)] px-[8px] py-[4px] font-[family-name:var(--font-mono)]"
                >
                  {formatCell(cell)}
                </td>
              ))}
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}

export function DataDisclosure({ table, caption }: { table: WidgetTable; caption: string }) {
  return (
    <details className="mt-[8px]">
      <summary className="cursor-pointer text-[length:var(--font-size-sm)] text-[color:var(--text-muted)]">
        Show data table
      </summary>
      <DataTable table={table} caption={caption} />
    </details>
  );
}
