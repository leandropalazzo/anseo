// Global filter helpers. `/data` renders the saved preset only, so unsaved
// (session) filters are applied by re-running each widget's governed recipe
// with the same merge rules the API uses.

import type { GlobalFilters, WidgetParams, WidgetSpec } from "@/lib/dashboards/types";

export type DatePreset = "default" | "7d" | "30d" | "90d" | "custom";

export const PROVIDERS = [
  "openai",
  "anthropic",
  "gemini",
  "perplexity",
  "grok",
  "mistral",
  "openrouter",
] as const;

const DAY_MS = 86_400_000;

export function presetOf(filters: GlobalFilters): DatePreset {
  if (filters.end_date) return "custom";
  if (filters.window_days === undefined) return "default";
  if ([7, 30, 90].includes(filters.window_days)) return `${filters.window_days}d` as DatePreset;
  return "custom";
}

/** Inclusive day count between two `YYYY-MM-DD` dates, or null when invalid. */
export function windowBetween(start: string, end: string): number | null {
  const from = Date.parse(`${start}T00:00:00Z`);
  const to = Date.parse(`${end}T00:00:00Z`);
  if (Number.isNaN(from) || Number.isNaN(to) || to < from) return null;
  return Math.round((to - from) / DAY_MS) + 1;
}

export function startDate(end: string, windowDays: number): string {
  const to = Date.parse(`${end}T00:00:00Z`);
  if (Number.isNaN(to)) return "";
  return new Date(to - (windowDays - 1) * DAY_MS).toISOString().slice(0, 10);
}

/** Drop unset fields so equal filters compare equal. */
export function normalizeFilters(filters: GlobalFilters): GlobalFilters {
  const out: GlobalFilters = {};
  if (filters.window_days !== undefined) out.window_days = filters.window_days;
  if (filters.end_date) out.end_date = filters.end_date;
  if (filters.providers?.length) out.providers = [...filters.providers].sort();
  if (filters.domain?.trim()) out.domain = filters.domain.trim();
  if (filters.compare && filters.compare !== "previous_period") out.compare = filters.compare;
  return out;
}

export function filtersEqual(a: GlobalFilters, b: GlobalFilters): boolean {
  return JSON.stringify(normalizeFilters(a)) === JSON.stringify(normalizeFilters(b));
}

/** The widget's parameters with the filters this recipe accepts on top. */
export function mergeParams(
  accepted: ReadonlyArray<string>,
  params: WidgetParams,
  filters: GlobalFilters,
): WidgetParams {
  const out: WidgetParams = { ...params };
  const normalized = normalizeFilters(filters);
  for (const key of ["window_days", "end_date", "providers", "domain"] as const) {
    if (normalized[key] !== undefined && accepted.includes(key)) out[key] = normalized[key];
  }
  return out;
}

const COMPARISON_COLUMNS = ["previous", "delta", "previous_value", "previous_period", "delta_pct"];

/** Mirrors the API: only the previous-period comparison exists. */
export function withoutComparison(spec: WidgetSpec): WidgetSpec {
  let table = spec.table;
  if (spec.recipe_id !== "citation_source_domain_gaps") {
    const keep = table.columns.map((c) => !COMPARISON_COLUMNS.includes(c));
    table = {
      columns: table.columns.filter((_, i) => keep[i]),
      rows: table.rows.map((row) => row.filter((_, i) => keep[i] ?? true)),
    };
  }
  return {
    ...spec,
    kpi_summary: spec.kpi_summary.map((k) => ({ ...k, delta: null })),
    series: spec.series.filter((s) => s.id !== "previous"),
    table,
  };
}

/** Parameters worth storing on a widget: accepted by the recipe and set. */
export function pickParams(accepted: ReadonlyArray<string>, params: WidgetParams): WidgetParams {
  return Object.fromEntries(
    Object.entries(params).filter(
      ([key, value]) =>
        accepted.includes(key) &&
        value !== null &&
        value !== undefined &&
        value !== "" &&
        !(Array.isArray(value) && value.length === 0),
    ),
  );
}
