import type { RecipeDetail, WidgetSpec } from "@/lib/dashboards/types";

export function makeSpec(overrides: Partial<WidgetSpec> = {}): WidgetSpec {
  const axis = { field: "x", label: "Provider", type: "category" };
  return {
    widget_spec_version: 1,
    recipe_id: "provider_sov_comparison",
    recipe_version: 1,
    catalog_version: "1.0.0",
    title: "Share of voice by provider",
    chart_type: "bar",
    axes: { x: axis, y: { field: "sov", label: "Share of voice", type: "percent" } },
    series: [{ id: "brand", label: "Acme", points: [{ x: "openai", y: 45.2 }] }],
    kpi_summary: [
      { metric_id: "share_of_voice", label: "Share of voice", value: 45.2, unit: "percent", delta: 2.5 },
    ],
    table: { columns: ["provider", "share_of_voice"], rows: [["openai", 45.2]] },
    lineage: {
      metrics: ["share_of_voice"],
      sources: ["mentions.entity"],
      definitions: [
        { metric_id: "share_of_voice", version: 1, definition: "Share of mention runs.", grain: "org x day" },
      ],
    },
    freshness: { as_of: "2026-05-31T09:00:00Z", rule: "last completed run" },
    parameters: { brand_id: "0196f000-0000-7000-8000-000000000001", window_days: 30 },
    provenance: { sql_hashes: [], row_count: 1, truncated: false, executed_at: "2026-05-31T09:00:00Z" },
    status: "ok",
    ...overrides,
  };
}

export const RECIPE: RecipeDetail = {
  catalog_version: "1.0.0",
  recipe_id: "provider_sov_comparison",
  version: 1,
  title: "Share of voice by provider",
  description: "Share of voice by AI provider.",
  topics: [],
  synonyms: [],
  parameter_schema: {
    type: "object",
    properties: {
      brand_id: { type: "string", format: "uuid" },
      window_days: { type: "integer", minimum: 1, maximum: 366, default: 30 },
    },
    required: [],
    additionalProperties: false,
  },
  defaults: { window_days: 30 },
  output_shape: { chart_type: "bar", description: "Bars" },
  lineage: { metrics: [], sources: [], definitions: [] },
  freshness_rule: "last completed run",
};
