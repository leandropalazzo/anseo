import {
  DataDisclosure,
  DataTable,
  formatValue,
  type WidgetViewProps,
} from "@/components/dashboards/widgets/shared";
import type { Series, TableCell } from "@/lib/dashboards/types";

const DASHES = ["", "6 4", "2 3", "8 3 2 3"];
const color = (i: number) => `var(--chart-${(i % 7) + 1})`;

/** Contiguous runs of measured points; a missing day breaks the line. */
function segments(series: Series, x: (i: number) => number, y: (v: number) => number): string[] {
  const out: string[][] = [[]];
  series.points.forEach((point, i) => {
    if (typeof point.y !== "number") {
      out.push([]);
      return;
    }
    out[out.length - 1].push(`${x(i)},${y(point.y)}`);
  });
  return out.filter((s) => s.length > 0).map((s) => s.join(" "));
}

export function TimeSeriesWidget({ spec }: WidgetViewProps) {
  const series = spec.series.filter((s) => s.points.length > 0);
  if (series.length === 0) return <DataTable table={spec.table} caption={spec.title} />;

  const length = Math.max(...series.map((s) => s.points.length));
  const values = series.flatMap((s) =>
    s.points.flatMap((p) => (typeof p.y === "number" ? [p.y] : [])),
  );
  const max = Math.max(1, ...values);
  const x = (i: number) => (length > 1 ? (i / (length - 1)) * 100 : 50);
  const y = (v: number) => 98 - (v / max) * 96;
  const label = (i: number) => {
    const point = series[0].points[i];
    return String(point?.date ?? point?.x ?? i);
  };
  const table = {
    columns: [spec.axes.x.label || "Day", ...series.map((s) => s.label)],
    rows: Array.from({ length }, (_, i): TableCell[] => [
      label(i),
      ...series.map((s) => s.points[i]?.y ?? null),
    ]),
  };

  return (
    <figure className="m-0">
      <ul className="m-0 mb-[6px] flex list-none flex-wrap gap-[12px] p-0 text-[length:var(--font-size-sm)]">
        {series.map((s, i) => (
          <li key={s.id} className="flex items-center gap-[6px]">
            <svg width="22" height="6" aria-hidden>
              <line x1="0" y1="3" x2="22" y2="3" stroke={color(i)} strokeWidth="2" strokeDasharray={DASHES[i % DASHES.length]} />
            </svg>
            {s.label}
          </li>
        ))}
      </ul>
      <p className="tabular-nums m-0 font-[family-name:var(--font-mono)] text-[length:var(--font-size-xs)] text-[color:var(--text-muted)]">
        {spec.axes.y.label}, peak {formatValue(max)}
      </p>
      <svg
        role="img"
        aria-label={`${spec.title}: ${spec.chart_type} chart of ${series.map((s) => s.label).join(" and ")}, peak ${formatValue(max)}`}
        viewBox="0 0 100 100"
        preserveAspectRatio="none"
        className="block h-[180px] w-full border-b border-[color:var(--hairline)]"
      >
        {series.map((s, i) =>
          segments(s, x, y).map((points, j) => (
            <g key={`${s.id}-${j}`}>
              {spec.chart_type === "area" && (
                <polygon
                  points={`${points.split(",")[0]},100 ${points} ${points.split(" ").at(-1)?.split(",")[0]},100`}
                  fill={color(i)}
                  opacity="0.14"
                />
              )}
              <polyline
                points={points}
                fill="none"
                stroke={color(i)}
                strokeWidth="2"
                strokeDasharray={DASHES[i % DASHES.length]}
                vectorEffect="non-scaling-stroke"
              />
            </g>
          )),
        )}
      </svg>
      <div className="tabular-nums flex justify-between font-[family-name:var(--font-mono)] text-[length:var(--font-size-xs)] text-[color:var(--text-muted)]">
        <span>{label(0)}</span>
        <span>{label(length - 1)}</span>
      </div>
      <DataDisclosure table={table} caption={`${spec.title} data`} />
    </figure>
  );
}
