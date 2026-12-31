import {
  formatCell,
  formatValue,
  humanize,
  providerLabel,
  type WidgetViewProps,
} from "@/components/dashboards/widgets/shared";
import { PILL, PILL_DANGER, PILL_OK, PILL_WARN } from "@/components/dashboards/ui";

// The board's status pills: 12 px mono, 3 px by 8 px padding, rounded.
const TONES: Readonly<Record<string, string>> = {
  contradicted: PILL_DANGER,
  unsupported: PILL_WARN,
  supported: PILL_OK,
};

export function ClaimGapListWidget({ spec }: WidgetViewProps) {
  const column = (name: string) => spec.table.columns.indexOf(name);
  const claim = column("claim") >= 0 ? column("claim") : 0;
  const provider = column("provider");
  const support = column("support");
  const fact = column("fact_key");

  return (
    <div>
      <dl className="m-0 mb-[14px] flex flex-wrap gap-[16px]">
        {spec.kpi_summary.map((kpi) => (
          <div key={kpi.metric_id} className="flex items-baseline gap-[6px]">
            <dt className="text-[color:var(--text-muted)]">{kpi.label}</dt>
            <dd className="tabular-nums m-0 font-[family-name:var(--font-mono)]">
              {formatValue(kpi.value, kpi.unit)}
            </dd>
          </div>
        ))}
      </dl>
      {/* 12 px under each item plus this 2 px gap is the board's 14 px panel gap. */}
      <ul className="m-0 flex list-none flex-col gap-[2px] p-0">
        {spec.table.rows.map((row, i) => {
          const status = support >= 0 ? String(row[support] ?? "") : "";
          return (
            <li
              key={i}
              className="flex flex-col items-start gap-[6px] border-t border-[color:var(--border)] pb-[12px] pt-[12px] text-[13px] leading-[1.55]"
            >
              {status && (
                <span data-testid="claim-status" data-tone={status in TONES ? status : "neutral"} className={TONES[status] ?? PILL}>
                  {humanize(status)}
                </span>
              )}
              <p className="m-0 break-words">{formatCell(row[claim] ?? null)}</p>
              {(provider >= 0 || (fact >= 0 && row[fact] !== null)) && (
                <p className="m-0 flex flex-wrap items-center gap-[8px] text-[color:var(--text-muted)]">
                  {provider >= 0 && <span>{providerLabel(String(row[provider] ?? ""))}</span>}
                  {fact >= 0 && row[fact] !== null && (
                    <span className="font-[family-name:var(--font-mono)]">
                      Fact: {formatCell(row[fact] ?? null)}
                    </span>
                  )}
                </p>
              )}
            </li>
          );
        })}
      </ul>
    </div>
  );
}
