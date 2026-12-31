import {
  DataDisclosure,
  DataTable,
  formatValue,
  type WidgetViewProps,
} from "@/components/dashboards/widgets/shared";
import type { Series, TableCell } from "@/lib/dashboards/types";

const DASHES = ["", "6 4", "2 3", "8 3 2 3"];
// Single points have no dash pattern, so series also differ by marker shape.
const MARKERS = ["rounded-full", "rounded-none", "rounded-none rotate-45", "rounded-[2px]"];
const color = (i: number) => `var(--chart-${(i % 7) + 1})`;

/**
 * The board's line weights: 2.5 px for a measured series and a thin faint
 * dashed line for the previous period, whatever its position.
 */
function lineStyle(id: string, i: number) {
  return id === "previous"
    ? { stroke: "var(--text-faint)", width: "1.5", dash: "5 5" }
    : { stroke: color(i), width: "2.5", dash: DASHES[i % DASHES.length] };
}

type Point = readonly [x: number, y: number];

/** Contiguous runs of measured points; a missing day breaks the line. */
function segments(series: Series, x: (i: number) => number, y: (v: number) => number): Point[][] {
  const out: Point[][] = [[]];
  series.points.forEach((point, i) => {
    if (typeof point.y !== "number") {
      out.push([]);
      return;
    }
    out[out.length - 1].push([x(i), y(point.y)]);
  });
  return out.filter((s) => s.length > 0);
}

const clean = (value: number) => Number(value.toPrecision(12));

/**
 * Round tick values covering the data. Zero is always included, so
 * non-negative data starts at zero and negative data has a baseline.
 */
export function axisTicks(values: ReadonlyArray<number>): number[] {
  const low = Math.min(0, ...values);
  let high = Math.max(0, ...values);
  if (high === low) high = 1;
  const rough = (high - low) / 4;
  const magnitude = 10 ** Math.floor(Math.log10(rough));
  const step = ([1, 2, 2.5, 5].find((m) => m * magnitude >= rough) ?? 10) * magnitude;
  const first = Math.floor(clean(low / step));
  const last = Math.ceil(clean(high / step));
  return Array.from({ length: last - first + 1 }, (_, i) => clean((first + i) * step));
}

function tickLabels(ticks: ReadonlyArray<number>, unit: string): string[] {
  const step = ticks[1] - ticks[0];
  const format = new Intl.NumberFormat("en-US", {
    maximumFractionDigits: Math.min(20, Math.max(0, 1 - Math.floor(Math.log10(step)))),
  });
  return ticks.map((t) => `${format.format(t)}${unit === "percent" ? "%" : ""}`);
}

export function TimeSeriesWidget({ spec }: WidgetViewProps) {
  const series = spec.series.filter((s) => s.points.length > 0);
  if (series.length === 0) return <DataTable table={spec.table} caption={spec.title} />;

  const length = Math.max(...series.map((s) => s.points.length));
  const values = series.flatMap((s) =>
    s.points.flatMap((p) => (typeof p.y === "number" ? [p.y] : [])),
  );
  const peak = formatValue(values.length > 0 ? Math.max(...values) : null);
  const ticks = axisTicks(values);
  const tickText = tickLabels(ticks, spec.axes.y.type);
  const low = ticks[0];
  const span = ticks[ticks.length - 1] - low;
  const x = (i: number) => (length > 1 ? (i / (length - 1)) * 100 : 50);
  const y = (v: number) => 98 - ((v - low) / span) * 96;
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
  const drawn = series.map((s) => ({ id: s.id, runs: segments(s, x, y) }));

  return (
    <figure className="m-0">
      <ul
        data-testid="series-legend"
        className="m-0 mb-[14px] flex list-none flex-wrap gap-[16px] p-0 text-[12px] text-[color:var(--text-muted)]"
      >
        {series.map((s, i) => (
          <li key={s.id} className="flex items-center gap-[6px]">
            <span aria-hidden className="relative flex h-[10px] w-[22px] shrink-0 items-center justify-center">
              <svg width="22" height="6" className="absolute">
                <line x1="0" y1="3" x2="22" y2="3" stroke={lineStyle(s.id, i).stroke} strokeWidth={lineStyle(s.id, i).width} strokeDasharray={lineStyle(s.id, i).dash} />
              </svg>
              {drawn[i].runs.some((run) => run.length === 1) && (
                <span
                  data-testid="legend-marker"
                  className={`relative block h-[7px] w-[7px] ${MARKERS[i % MARKERS.length]}`}
                  style={{ background: lineStyle(s.id, i).stroke }}
                />
              )}
            </span>
            {s.label}
          </li>
        ))}
      </ul>
      <p className="tabular-nums m-0 mb-[6px] font-[family-name:var(--font-mono)] text-[11px] text-[color:var(--text-faint)]">
        {spec.axes.y.label}, peak {peak}
      </p>
      <div className="grid grid-cols-[auto_minmax(0,1fr)] gap-x-[4px]">
        {/* Placed with the same percentages as the plot, so ticks line up. */}
        <div
          aria-hidden
          data-testid="y-axis"
          className="tabular-nums relative h-[180px] font-[family-name:var(--font-mono)] text-[11px] text-[color:var(--text-faint)]"
          style={{ width: `${Math.max(...tickText.map((t) => t.length))}ch` }}
        >
          {ticks.map((tick, i) => (
            <span
              key={tick}
              data-testid="y-tick"
              className="absolute right-0 -translate-y-1/2 whitespace-nowrap leading-none"
              style={{ top: `${y(tick)}%` }}
            >
              {tickText[i]}
            </span>
          ))}
        </div>
        <div className="relative mx-[4px] h-[180px] min-w-0">
          <svg
            role="img"
            aria-label={`${spec.title}: ${spec.chart_type} chart of ${series.map((s) => s.label).join(" and ")}, peak ${peak}`}
            viewBox="0 0 100 100"
            preserveAspectRatio="none"
            className="block h-full w-full overflow-visible"
          >
            {ticks.map((tick) => (
              <line
                key={tick}
                x1="0"
                x2="100"
                y1={y(tick)}
                y2={y(tick)}
                stroke="var(--border)"
                strokeWidth="1"
                vectorEffect="non-scaling-stroke"
              />
            ))}
            {drawn.map(({ id, runs }, i) =>
              runs
                .filter((run) => run.length > 1)
                .map((run, j) => {
                  const points = run.map((p) => p.join(",")).join(" ");
                  return (
                    <g key={`${id}-${j}`}>
                      {spec.chart_type === "area" && (
                        <polygon
                          points={`${run[0][0]},${y(0)} ${points} ${run[run.length - 1][0]},${y(0)}`}
                          fill={lineStyle(id, i).stroke}
                          opacity="0.14"
                        />
                      )}
                      <polyline
                        points={points}
                        fill="none"
                        stroke={lineStyle(id, i).stroke}
                        strokeWidth={lineStyle(id, i).width}
                        strokeDasharray={lineStyle(id, i).dash}
                        vectorEffect="non-scaling-stroke"
                      />
                    </g>
                  );
                }),
            )}
          </svg>
          {/* A lone point has no line. Drawn in HTML so the stretched SVG cannot distort it. */}
          {drawn.map(({ id, runs }, i) =>
            runs
              .filter((run) => run.length === 1)
              .map(([[px, py]]) => (
                <span
                  key={`${id}-${px}`}
                  aria-hidden
                  data-testid="point-marker"
                  className={`absolute -ml-[3.5px] -mt-[3.5px] block h-[7px] w-[7px] ${MARKERS[i % MARKERS.length]}`}
                  style={{ left: `${px}%`, top: `${py}%`, background: lineStyle(id, i).stroke }}
                />
              )),
          )}
        </div>
        <div />
        <div
          data-testid="x-axis"
          className="tabular-nums mx-[4px] flex justify-between font-[family-name:var(--font-mono)] text-[11px] text-[color:var(--text-faint)]"
        >
          <span>{label(0)}</span>
          <span>{label(length - 1)}</span>
        </div>
      </div>
      <DataDisclosure table={table} caption={`${spec.title} data`} />
    </figure>
  );
}
