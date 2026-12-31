import {
  DeltaBadge,
  formatValue,
  type WidgetViewProps,
} from "@/components/dashboards/widgets/shared";
import type { Kpi, WidgetSpec } from "@/lib/dashboards/types";

/** Each recipe's headline metric. The API's KPI order is not a ranking. */
const PRIMARY_METRIC: Readonly<Record<string, string>> = {
  citation_drop_diagnostics: "citation_count",
  provider_sov_comparison: "share_of_voice",
  readiness_vs_citation_correlation: "readiness_score",
  credit_burn_and_margin_forecast: "run_credits_consumed",
  claim_fact_check_gaps: "claim_gap_count",
  citation_source_domain_gaps: "competitor_only_domain_count",
};

/** The recipe's primary metric wins. The title is only a fallback for recipes without a mapping. */
export function headlineKpi(spec: WidgetSpec, title = ""): Kpi | undefined {
  const primary = spec.kpi_summary.find((k) => k.metric_id === PRIMARY_METRIC[spec.recipe_id]);
  if (primary) return primary;
  const needle = title.toLowerCase();
  return spec.kpi_summary.find((k) => needle.includes(k.label.toLowerCase())) ?? spec.kpi_summary[0];
}

export function KpiStatWidget({ spec, compare, title }: WidgetViewProps) {
  const headline = headlineKpi(spec, title);
  if (!headline) return <p>No headline figure for this recipe.</p>;
  const rest = spec.kpi_summary.filter((k) => k !== headline);
  const repeatsTitle = title?.trim().toLowerCase() === headline.label.toLowerCase();
  return (
    <div>
      {!repeatsTitle && (
        // A label and its figure, 6 px apart like a board field label and its control.
        <p data-testid="kpi-label" className="m-0 mb-[6px] text-[12px] text-[color:var(--text-muted)]">
          {headline.label}
        </p>
      )}
      <div>
        <span
          data-testid="kpi-value"
          // The board's `.big` has no letter spacing, unlike the serif headings,
          // so this sets the serif family without the `font-display` class.
          className="tabular-nums font-[family-name:var(--font-display)] text-[48px] leading-none tracking-[0em] text-[color:var(--text)]"
        >
          {formatValue(headline.value, headline.unit)}
        </span>
      </div>
      {compare && <DeltaBadge kpi={headline} variant="line" />}
      {rest.length > 0 && (
        <dl className="m-0 mt-[6px] flex flex-wrap gap-x-[16px] gap-y-[4px] text-[length:var(--font-size-sm)]">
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
