import {
  DataDisclosure,
  DataTable,
  DeltaBadge,
  formatValue,
  providerColor,
  providerLabel,
  type WidgetViewProps,
} from "@/components/dashboards/widgets/shared";

export function ProviderComparisonWidget({ spec, compare, compareRequested = compare, compareMode }: WidgetViewProps) {
  const providers = [
    ...new Set(spec.series.flatMap((s) => s.points.map((p) => String(p.x ?? "")))),
  ].filter(Boolean);
  if (providers.length === 0) return <DataTable table={spec.table} caption={spec.title} />;

  const unit = spec.axes.y.type;
  const values = spec.series.flatMap((s) => s.points.map((p) => p.y ?? 0));
  const max = unit === "percent" ? 100 : Math.max(1, ...values);
  const hasPrevious = spec.series.some((series) => series.id === "previous");
  const hasComparison = hasPrevious || spec.kpi_summary.some((k) => k.delta !== null);
  const opacity = (id: string) => (id === "previous" || id.startsWith("competitor:") ? 0.45 : 1);

  return (
    <figure className="m-0">
      <figcaption className="sr-only">
        {spec.title}: {spec.axes.y.label} for {providers.map(providerLabel).join(", ")}
      </figcaption>
      {hasPrevious && (
        <ul
          aria-label="Comparison legend"
          className="m-0 mb-[8px] flex list-none flex-wrap items-center gap-[12px] p-0 text-[length:var(--font-size-xs)] text-[color:var(--text-muted)]"
        >
          {spec.series.map((series) => (
            <li key={series.id} className="flex items-center gap-[5px]">
              <span
                aria-hidden
                className="inline-block h-[8px] w-[14px] rounded-[2px] bg-[color:var(--text-muted)]"
                style={{ opacity: opacity(series.id) }}
              />
              <span>{series.label}</span>
            </li>
          ))}
        </ul>
      )}
      {compare && !hasPrevious && spec.kpi_summary.some((k) => k.delta !== null) && (
        <p
          data-testid="provider-comparison-delta"
          className="m-0 mb-[8px] flex flex-wrap items-center gap-[8px] text-[length:var(--font-size-sm)] text-[color:var(--text-muted)]"
        >
          <span>Share of voice vs previous period</span>
          {spec.kpi_summary
            .filter((k) => k.delta !== null)
            .map((k) => (
              <DeltaBadge key={k.metric_id} kpi={k} />
            ))}
        </p>
      )}
      {compareRequested && !hasComparison && (
        <p className="m-0 mb-[8px] text-[length:var(--font-size-sm)] text-[color:var(--text-muted)]">
          {compareMode === "previous_year"
            ? "Previous-year comparison is unsupported, so no comparison is shown."
            : "Comparison with the previous period isn't available for this widget."}
        </p>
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
            const width = value === null ? 0 : Math.min(100, (value / max) * 100);
            return (
              <div
                key={series.id}
                className="grid grid-cols-[minmax(0,1fr)_minmax(0,2fr)_auto] items-center gap-[8px] text-[length:var(--font-size-sm)]"
              >
                <span className="min-w-0 break-words text-[color:var(--text-muted)]">{series.label}</span>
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
                    opacity={opacity(series.id)}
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
