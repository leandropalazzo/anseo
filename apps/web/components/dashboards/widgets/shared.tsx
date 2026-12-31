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
 * Metrics where a rise is unfavourable. Every other KPI metric improves as it
 * rises. The delta itself is always current minus previous.
 */
const LOWER_IS_BETTER: ReadonlySet<string> = new Set([
  "claim_gap_count",
  "claim_gap_rate",
  "competitor_only_domain_count",
]);

/**
 * `line` is the KPI card's change line under the value. Like the design board,
 * it is green when the change is favourable and red when it is not. The arrow
 * and sign still show the direction of the change itself.
 */
export function DeltaBadge({ kpi, variant = "badge" }: { kpi: Kpi; variant?: "badge" | "line" }) {
  if (kpi.delta === null) return null;
  const direction = kpi.delta > 0 ? "up" : kpi.delta < 0 ? "down" : "unchanged";
  const sign = kpi.delta > 0 ? "+" : "";
  const suffix = kpi.unit === "percent" ? " pts" : "";
  const favourable = LOWER_IS_BETTER.has(kpi.metric_id) ? kpi.delta < 0 : kpi.delta > 0;
  const lineTone =
    kpi.delta === 0
      ? "text-[color:var(--text-muted)]"
      : favourable
        ? "text-[color:var(--ok)]"
        : "text-[color:var(--danger)]";
  return (
    <span
      data-testid="delta-badge"
      data-tone={variant === "line" ? (kpi.delta === 0 ? "neutral" : favourable ? "favourable" : "unfavourable") : undefined}
      className={`tabular-nums items-center gap-[4px] font-[family-name:var(--font-mono)] ${
        variant === "line"
          ? `mt-[14px] flex text-[12px] leading-none ${lineTone}`
          : // The board's change figures are 12 px mono. The 16.5 px line box is
            // the one the badge had at 11 px, so no panel grows.
            "inline-flex rounded-[var(--radius-sm)] border border-[color:var(--border)] px-[6px] text-[12px] leading-[16.5px] text-[color:var(--text)]"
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

/**
 * Spread onto a container whose side padding the data table may cancel: 20 px,
 * or 14 px on an edit-mode card. The table runs to the panel edges only inside
 * such a container. Anywhere else, such as the Ask drawer's recipe card, it
 * stays inside its container.
 */
export const TABLE_BLEED = { "data-table-bleed": "" } as const;

export function DataTable({ table, caption }: { table: WidgetTable; caption: string }) {
  return (
    <div
      className="-mx-[20px] max-w-none overflow-x-auto [[data-edit]_&]:-mx-[14px] [&:not([data-table-bleed]_*)]:mx-0"
      tabIndex={0}
      role="region"
      aria-label={`${caption}, scrollable table`}
    >
      <table className="w-full border-collapse text-left text-[13px] leading-[1.55]">
        <caption className="sr-only">{caption}</caption>
        <thead>
          <tr>
            {table.columns.map((column) => (
              <th
                key={column}
                scope="col"
                className="whitespace-nowrap border-b border-[color:var(--border)] px-[16px] py-[12px] font-[family-name:var(--font-mono)] text-[11px] font-medium uppercase tracking-[0.08em] text-[color:var(--text-faint)]"
              >
                {humanize(column)}
              </th>
            ))}
          </tr>
        </thead>
        <tbody>
          {table.rows.map((row, i) => (
            <tr key={i}>
              {row.map((cell, j) =>
                j === 0 ? (
                  <th
                    key={j}
                    scope="row"
                    className="border-b border-[color:var(--border)] px-[16px] py-[12px] text-left font-semibold text-[color:var(--text)]"
                  >
                    {formatCell(cell)}
                  </th>
                ) : (
                  <td
                    key={j}
                    className="tabular-nums border-b border-[color:var(--border)] px-[16px] py-[12px] font-[family-name:var(--font-mono)]"
                  >
                    {formatCell(cell)}
                  </td>
                ),
              )}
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
      {/* The board's legend text: 12 px muted. The 16.5 px line box is the one
          this line had at 11 px; a provider comparison panel has no height to spare. */}
      <summary className="cursor-pointer text-[12px] leading-[16.5px] text-[color:var(--text-muted)]">
        Show data table
      </summary>
      <DataTable table={table} caption={caption} />
    </details>
  );
}
