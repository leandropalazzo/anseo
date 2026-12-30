import {
  formatCell,
  formatValue,
  humanize,
  providerLabel,
  type WidgetViewProps,
} from "@/components/dashboards/widgets/shared";
import { Pill, type PillTone } from "@/components/ui/pill";

const TONES: Readonly<Record<string, PillTone>> = {
  contradicted: "danger",
  unsupported: "warn",
  supported: "ok",
};

export function ClaimGapListWidget({ spec }: WidgetViewProps) {
  const column = (name: string) => spec.table.columns.indexOf(name);
  const claim = column("claim") >= 0 ? column("claim") : 0;
  const provider = column("provider");
  const support = column("support");
  const fact = column("fact_key");

  return (
    <div>
      <dl className="m-0 mb-[8px] flex flex-wrap gap-[16px]">
        {spec.kpi_summary.map((kpi) => (
          <div key={kpi.metric_id} className="flex items-baseline gap-[6px]">
            <dt className="text-[color:var(--text-muted)]">{kpi.label}</dt>
            <dd className="tabular-nums m-0 font-[family-name:var(--font-mono)]">
              {formatValue(kpi.value, kpi.unit)}
            </dd>
          </div>
        ))}
      </dl>
      <ul className="m-0 list-none p-0">
        {spec.table.rows.map((row, i) => {
          const status = support >= 0 ? String(row[support] ?? "") : "";
          return (
            <li
              key={i}
              className="flex flex-col items-start gap-[6px] border-t border-[color:var(--border)] pb-[12px] pt-[12px] text-[13px]"
            >
              {status && <Pill tone={TONES[status] ?? "neutral"}>{humanize(status)}</Pill>}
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
