import {
  DeltaBadge,
  formatValue,
  type WidgetViewProps,
} from "@/components/dashboards/widgets/shared";

export function KpiStatWidget({ spec, compare }: WidgetViewProps) {
  const [headline, ...rest] = spec.kpi_summary;
  if (!headline) return <p>No headline figure for this recipe.</p>;
  return (
    <div>
      <p className="m-0 text-[color:var(--text-muted)]">{headline.label}</p>
      <div className="flex flex-wrap items-baseline gap-[8px]">
        <span
          data-testid="kpi-value"
          className="font-display tabular-nums text-[48px] leading-none text-[color:var(--text)]"
        >
          {formatValue(headline.value, headline.unit)}
        </span>
        {compare && <DeltaBadge kpi={headline} />}
      </div>
      {rest.length > 0 && (
        <dl className="m-0 mt-[8px] flex flex-wrap gap-x-[16px] gap-y-[4px] text-[length:var(--font-size-sm)]">
          {rest.map((kpi) => (
            <div key={kpi.metric_id} className="flex items-baseline gap-[6px]">
              <dt className="text-[color:var(--text-muted)]">{kpi.label}</dt>
              <dd className="tabular-nums m-0 font-[family-name:var(--font-mono)]">
                {formatValue(kpi.value, kpi.unit)}
              </dd>
            </div>
          ))}
        </dl>
      )}
    </div>
  );
}
