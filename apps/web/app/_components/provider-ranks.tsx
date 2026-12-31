import { Bar } from "@/components/charts/bar";
import { ProviderDot } from "@/components/ui/provider-dot";
import { resolveProviderIdentity } from "@/lib/provider-colors";

export interface ProviderRankRow {
  provider: string;
  count: number;
  rank: number;
  rate: number;
}

export interface ProviderRanksProps {
  providers: ReadonlyArray<ProviderRankRow>;
  /** Primary brand name (lower-cased for the footer caption). */
  brand: string;
  /** Distinct prompt count for the footer caption. */
  promptCount: number;
}

function toneFor(rate: number): "ok" | "warn" | "danger" {
  if (rate >= 0.3) return "ok";
  if (rate >= 0.1) return "warn";
  return "danger";
}

export function ProviderRanks({
  providers,
  brand,
  promptCount,
}: ProviderRanksProps) {
  return (
    <div className="@container flex flex-col gap-[10px]">
      {providers.map((p) => {
        const tone = toneFor(p.rate);
        const identity = resolveProviderIdentity(p.provider);
        return (
          <div
            key={p.provider}
            className="grid grid-cols-[minmax(0,1fr)_auto] items-center gap-x-[12px] gap-y-[4px] @min-[384px]:grid-cols-[minmax(0,1.3fr)_auto_minmax(70px,1fr)_auto]"
          >
            <div className="flex min-w-0 items-center gap-[8px]">
              <ProviderDot provider={p.provider} />
              <span
                title={identity.label}
                className="truncate text-[length:var(--font-size-sm)]"
              >
                {identity.label}
              </span>
            </div>
            <div className="whitespace-nowrap font-[family-name:var(--font-mono)] text-[length:var(--font-size-sm)] text-[color:var(--text-muted)]">
              {(p.rate * 100).toFixed(0)}% seen
            </div>
            <Bar
              value={p.rate}
              max={1}
              color={`var(--${tone})`}
              height={6}
              ariaLabel={`${identity.label} presence rate`}
              className="col-span-2 @min-[384px]:col-span-1"
            />
            <div className="col-span-2 text-right font-[family-name:var(--font-mono)] text-[length:var(--font-size-xs)] text-[color:var(--text-muted)] @min-[384px]:col-span-1 @min-[384px]:whitespace-nowrap">
              {p.rank > 0 ? `rank ${p.rank.toFixed(1)} when seen` : "not seen"} · {p.count}r
            </div>
          </div>
        );
      })}
      <div className="mt-[6px] flex flex-wrap items-center gap-[6px] border-t border-[color:var(--hairline)] pt-[8px] font-[family-name:var(--font-mono)] [overflow-wrap:anywhere] text-[length:var(--font-size-xs)] text-[color:var(--text-faint)]">
        brand={brand.toLowerCase()} · window=7d · prompts={promptCount} · runs=
        {providers.reduce((a, p) => a + p.count, 0)}
      </div>
    </div>
  );
}
