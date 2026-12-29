import {
  DataDisclosure,
  DataTable,
  formatValue,
  type WidgetViewProps,
} from "@/components/dashboards/widgets/shared";

export function ReadinessScatterWidget({ spec }: WidgetViewProps) {
  const points = spec.series
    .flatMap((s) => s.points)
    .flatMap((p) =>
      typeof p.x === "number" && typeof p.y === "number"
        ? [{ x: p.x, y: p.y, domain: p.domain ?? "" }]
        : [],
    );
  if (points.length === 0) return <DataTable table={spec.table} caption={spec.title} />;

  const maxX = Math.max(100, ...points.map((p) => p.x));
  const maxY = Math.max(100, ...points.map((p) => p.y));

  return (
    <figure className="m-0">
      <p className="m-0 text-[length:var(--font-size-xs)] text-[color:var(--text-muted)]">
        {spec.axes.y.label} (0 to {formatValue(maxY)})
      </p>
      <svg
        role="img"
        aria-label={`${spec.title}: ${points.length} audited domains plotted by ${spec.axes.x.label} and ${spec.axes.y.label}`}
        width="100%"
        height="180"
        className="block overflow-visible border-b border-l border-[color:var(--border-strong)]"
      >
        {points.map((p, i) => (
          <circle
            key={`${p.domain}-${i}`}
            cx={`${3 + (p.x / maxX) * 94}%`}
            cy={`${97 - (p.y / maxY) * 94}%`}
            r="5"
            fill="var(--chart-1)"
          >
            <title>
              {p.domain}: readiness {formatValue(p.x)}, citation rate {formatValue(p.y, "percent")}
            </title>
          </circle>
        ))}
      </svg>
      <p className="m-0 text-right text-[length:var(--font-size-xs)] text-[color:var(--text-muted)]">
        {spec.axes.x.label} (0 to {formatValue(maxX)})
      </p>
      <DataDisclosure table={spec.table} caption={`${spec.title} data`} />
    </figure>
  );
}
