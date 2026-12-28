import {
  DataDisclosure,
  DataTable,
  formatValue,
  providerColor,
  providerLabel,
  type WidgetViewProps,
} from "@/components/dashboards/widgets/shared";

export function ProviderComparisonWidget({ spec, compare }: WidgetViewProps) {
  const providers = [
    ...new Set(spec.series.flatMap((s) => s.points.map((p) => String(p.x ?? "")))),
  ].filter(Boolean);
  if (providers.length === 0) return <DataTable table={spec.table} caption={spec.title} />;

  const unit = spec.axes.y.type;
  const values = spec.series.flatMap((s) => s.points.map((p) => p.y ?? 0));
  const max = unit === "percent" ? 100 : Math.max(1, ...values);
  const showLegend = spec.series.length > 1 || compare;

  return (
    <figure className="m-0">
      <figcaption className="sr-only">
        {spec.title}: {spec.axes.y.label} for {providers.map(providerLabel).join(", ")}
      </figcaption>
      {showLegend && (
        <ul
          aria-label="Bar series legend"
          className="m-0 mb-[8px] flex list-none flex-wrap items-center gap-[12px] p-0 text-[length:var(--font-size-xs)] text-[color:var(--text-muted)]"
        >
          {spec.series.map((series, idx) => {
            const primary = series.id === "brand" || series.id === "current" || (idx === 0 && spec.series.length === 1);
            return (
              <li key={series.id} className="flex items-center gap-[5px]">
                <span
                  aria-hidden
                  className="inline-block h-[8px] w-[14px] rounded-[2px] bg-[color:var(--accent)]"
                  style={{ opacity: primary ? 1 : 0.45 }}
                />
                <span>{series.label}</span>
              </li>
            );
          })}
          {compare && !spec.series.some((s) => s.id === "previous") && (
            <li className="font-[family-name:var(--font-mono)] text-[color:var(--text-faint)]">
              Current period bars
            </li>
          )}
        </ul>
      )}
      {providers.map((provider) => (
        <div key={provider} className="mb-[8px]">
          <p className="m-0 flex items-center gap-[6px] font-semibold">
            <span aria-hidden style={{ color: providerColor(provider) }}>
              █
            </span>
            {providerLabel(provider)}
          </p>
          {spec.series.map((series) => {
            const value = series.points.find((p) => String(p.x) === provider)?.y ?? null;
            const primary = series.id === "brand" || spec.series.length === 1;
            const width = value === null ? 0 : Math.min(100, (value / max) * 100);
            return (
              <div
                key={series.id}
                className="grid grid-cols-[minmax(0,1fr)_minmax(0,2fr)_auto] items-center gap-[8px] text-[length:var(--font-size-sm)]"
              >
                <span className="truncate text-[color:var(--text-muted)]">{series.label}</span>
                <svg
                  width="100%"
                  height="10"
                  role="img"
                  aria-label={`${series.label} on ${providerLabel(provider)}: ${formatValue(value, unit)}`}
                >
                  <rect width="100%" height="10" rx="2" fill="var(--bg-elev-2)" />
                  <rect
                    width={`${width}%`}
                    height="10"
                    rx="2"
                    fill={providerColor(provider)}
                    opacity={primary ? 1 : 0.45}
                  />
                </svg>
                <span className="tabular-nums font-[family-name:var(--font-mono)]">
                  {formatValue(value, unit)}
                </span>
              </div>
            );
          })}
        </div>
      ))}
      <DataDisclosure table={spec.table} caption={`${spec.title} data`} />
    </figure>
  );
}
