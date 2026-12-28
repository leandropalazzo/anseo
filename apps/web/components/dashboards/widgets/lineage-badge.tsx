import type { WidgetSpec } from "@/lib/dashboards/types";

/** Evidence Card: where a governed result came from. */
export function LineageBadge({ spec }: { spec: WidgetSpec }) {
  return (
    <details data-testid="lineage-badge" className="min-w-0 text-[length:var(--font-size-sm)]">
      <summary className="cursor-pointer text-[color:var(--text-muted)]">
        Lineage:{" "}
        <span className="break-all font-[family-name:var(--font-mono)]">
          {spec.recipe_id} v{spec.recipe_version}
        </span>
      </summary>
      <div
        className="mt-[4px] max-h-[180px] overflow-auto rounded-[var(--radius-sm)] border border-[color:var(--border)] p-[8px]"
        tabIndex={0}
        role="region"
        aria-label="Evidence Card"
      >
        <dl className="m-0 grid grid-cols-1 gap-[4px] break-words">
          <dt className="font-semibold">Recipe</dt>
          <dd className="m-0 font-[family-name:var(--font-mono)]">
            {spec.recipe_id}, version {spec.recipe_version}
          </dd>
          <dt className="font-semibold">Metric definitions</dt>
          {spec.lineage.definitions.length === 0 && <dd className="m-0">None recorded.</dd>}
          {spec.lineage.definitions.map((d) => (
            <dd key={d.metric_id} className="m-0">
              <span className="font-[family-name:var(--font-mono)]">
                {d.metric_id} v{d.version}
              </span>
              : {d.definition} <span className="text-[color:var(--text-muted)]">({d.grain})</span>
            </dd>
          ))}
          <dt className="font-semibold">Sources</dt>
          <dd className="m-0 font-[family-name:var(--font-mono)]">
            {spec.lineage.sources.join(", ") || "None recorded."}
          </dd>
          <dt className="font-semibold">Freshness</dt>
          <dd className="m-0">
            As of {spec.freshness.as_of ?? "no data"} (rule: {spec.freshness.rule})
          </dd>
        </dl>
      </div>
    </details>
  );
}
