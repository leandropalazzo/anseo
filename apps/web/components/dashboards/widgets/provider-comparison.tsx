import {
  DataDisclosure,
  DataTable,
  DeltaBadge,
  formatValue,
  providerColor,
  providerLabel,
  type WidgetViewProps,
} from "@/components/dashboards/widgets/shared";

export function ProviderComparisonWidget({ spec, compare, compareRequested = compare }: WidgetViewProps) {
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
          className="m-0 mb-[14px] flex list-none flex-wrap items-center gap-[16px] p-0 text-[12px] text-[color:var(--text-muted)]"
        >
          {spec.series.map((series) => (
            <li key={series.id} className="flex items-center gap-[6px]">
              <span
                aria-hidden
                className="inline-block h-[10px] w-[10px] rounded-[2px] bg-[color:var(--text-muted)]"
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
          className="m-0 mb-[14px] flex flex-wrap items-center gap-[8px] text-[12px] text-[color:var(--text-muted)]"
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
        <p className="m-0 mb-[14px] text-[12px] text-[color:var(--text-muted)]">
          Comparison with the previous period isn&apos;t available for this widget.
        </p>
      )}
      {/* The board's bar rows: a label of at least 88 px, a 22 px square-ended
          bar and a mono value of at least 48 px, 12 px apart, in 13 px text.
          One grid holds every row, so the bars line up across providers. */}
      <div
        data-testid="provider-bars"
        className="grid grid-cols-[fit-content(40%)_minmax(0,1fr)_max-content] items-center gap-x-[12px] gap-y-[4px] text-[13px]"
      >
        {providers.map((provider, i) => (
          <div key={provider} className="contents">
            <p className={`col-span-3 m-0 flex items-center gap-[6px] font-semibold ${i > 0 ? "mt-[6px]" : ""}`}>
              <span aria-hidden style={{ color: providerColor(provider) }}>
                █
              </span>
              {providerLabel(provider)}
            </p>
            {spec.series.map((series) => {
              const value = series.points.find((p) => String(p.x) === provider)?.y ?? null;
              const width = value === null ? 0 : Math.min(100, (value / max) * 100);
              return (
                <div key={series.id} data-testid="provider-bar-row" className="contents">
                  <span className="min-w-[88px] break-words">{series.label}</span>
                  <svg
                    width="100%"
                    height="22"
                    role="img"
                    aria-label={`${series.label} on ${providerLabel(provider)}: ${formatValue(value, unit)}`}
                  >
                    <rect width="100%" height="22" fill="var(--bg-elev-2)" />
                    <rect
                      width={`${width}%`}
                      height="22"
                      fill={providerColor(provider)}
                      opacity={opacity(series.id)}
                    />
                  </svg>
                  <span className="tabular-nums min-w-[48px] font-[family-name:var(--font-mono)]">
                    {formatValue(value, unit)}
                  </span>
                </div>
              );
            })}
          </div>
        ))}
      </div>
      <DataDisclosure table={spec.table} caption={`${spec.title} data`} />
    </figure>
  );
}
