// Wire types for Citation Intelligence governed analytics (Story 69.1) and
// custom dashboards (Story 69.2). Mirrors the Rust handlers 1:1.

export type WidgetStatus = "ok" | "empty" | "source_unavailable";

export interface Axis {
  field: string;
  label: string;
  type: string;
}

export interface SeriesPoint {
  x?: string | number | null;
  y?: number | null;
  date?: string;
  domain?: string;
}

export interface Series {
  id: string;
  label: string;
  points: SeriesPoint[];
}

export interface Kpi {
  metric_id: string;
  label: string;
  value: number | null;
  unit: string;
  delta: number | null;
}

export type TableCell = string | number | boolean | null;

export interface WidgetTable {
  columns: string[];
  rows: TableCell[][];
}

export interface MetricDefinition {
  metric_id: string;
  version: number;
  definition: string;
  grain: string;
}

export interface Lineage {
  metrics: string[];
  sources: string[];
  definitions: MetricDefinition[];
}

export interface Freshness {
  as_of: string | null;
  rule: string;
}

export interface Provenance {
  sql_hashes: string[];
  row_count: number;
  truncated: boolean;
  executed_at: string;
}

export type WidgetParams = Record<string, unknown>;

export interface WidgetSpec {
  widget_spec_version: number;
  recipe_id: string;
  recipe_version: number;
  catalog_version: string;
  title: string;
  chart_type: string;
  axes: { x: Axis; y: Axis };
  series: Series[];
  kpi_summary: Kpi[];
  table: WidgetTable;
  lineage: Lineage;
  freshness: Freshness;
  parameters: WidgetParams;
  provenance: Provenance;
  status: WidgetStatus;
  message?: string;
}

export interface RecipeSummary {
  recipe_id: string;
  version: number;
  title: string;
  description: string;
  matched_topics: string[];
}

export interface RecipeListResponse {
  catalog_version: string;
  recipes: RecipeSummary[];
}

export interface ParameterSchema {
  type: "string" | "integer" | "array";
  format?: string;
  description?: string;
  default?: number | string;
  minimum?: number;
  maximum?: number;
  maxLength?: number;
  items?: { type: string; enum: string[] };
  minItems?: number;
}

export interface MetricSummary {
  metric_id: string;
  version: number;
  display_name: string;
  definition: string;
  unit: string;
  aggregation: string;
  grain: string;
}

export interface RecipeDetail {
  catalog_version: string;
  recipe_id: string;
  version: number;
  title: string;
  description: string;
  topics: string[];
  synonyms: string[];
  parameter_schema: {
    type: "object";
    properties: Record<string, ParameterSchema>;
    required: string[];
    additionalProperties: boolean;
  };
  defaults: Record<string, number | string>;
  output_shape: { chart_type: string; description: string };
  lineage: {
    metrics: string[];
    sources: string[];
    definitions: MetricSummary[];
  };
  freshness_rule: string;
}

export interface MetricListResponse {
  catalog_version: string;
  metrics: MetricSummary[];
}

export interface FairUse {
  limit: number;
  remaining: number;
  reset_at: string;
  daily_limit: number;
  daily_remaining: number;
  daily_reset_at: string;
}

export interface SuggestedRecipe {
  recipe_id: string;
  title: string;
}

export interface AskResponse {
  status: "ok" | "no_match";
  answer: string;
  widget: WidgetSpec | null;
  lineage: Lineage | null;
  credits_charged: number;
  fair_use: FairUse;
  suggested_recipes: SuggestedRecipe[];
}

export interface FairUseError {
  error: "analytics_fair_use_limit_exceeded";
  message: string;
  retry_after_seconds: number;
  credits_charged: number;
}

export const COMPARES = ["previous_period", "none"] as const;
export type Compare = (typeof COMPARES)[number];

export interface GlobalFilters {
  window_days?: number;
  end_date?: string;
  providers?: string[];
  domain?: string;
  compare?: Compare;
}

export type WidgetType =
  | "kpi"
  | "time_series"
  | "provider_bar"
  | "citation_matrix"
  | "readiness_scatter"
  | "claim_gap_list";

export const WIDGET_TYPES: ReadonlyArray<{ type: WidgetType; label: string; hint: string }> = [
  { type: "kpi", label: "KPI stat", hint: "A single headline figure." },
  { type: "time_series", label: "Time series", hint: "A trend over days." },
  { type: "provider_bar", label: "Provider comparison", hint: "Bars by AI provider." },
  { type: "citation_matrix", label: "Citation matrix", hint: "A dense table." },
  { type: "readiness_scatter", label: "Readiness scatter", hint: "Readiness against citation rate." },
  { type: "claim_gap_list", label: "Claim gap list", hint: "Claims that need attention." },
];

export interface LayoutItem {
  widget_id: string;
  x: number;
  y: number;
  w: number;
  h: number;
}

export interface DashboardWidget {
  id: string;
  recipe_id: string;
  recipe_version: number;
  params: WidgetParams;
  widget_type: WidgetType;
  title: string | null;
  x: number;
  y: number;
  w: number;
  h: number;
  options: Record<string, unknown>;
  created_at: string;
  updated_at: string;
}

export interface DashboardBase {
  id: string;
  name: string;
  description: string | null;
  template_id: string | null;
  global_filters: GlobalFilters;
  is_pinned: boolean;
  pinned_at: string | null;
  created_by: string | null;
  updated_by: string | null;
  created_at: string;
  updated_at: string;
}

export interface DashboardSummary extends DashboardBase {
  widget_count: number;
  permissions?: DashboardPermissions;
}

/** What the caller may do, as derived by the server. */
export interface DashboardPermissions {
  can_write: boolean;
  can_view_billing: boolean;
  can_share?: boolean;
  can_duplicate?: boolean;
  /** A check could not be completed, so a `false` may not be a denial. */
  permissions_unavailable?: boolean;
}

export interface Dashboard extends DashboardBase {
  widgets: DashboardWidget[];
  permissions?: DashboardPermissions;
}

export interface DashboardList {
  dashboards: DashboardSummary[];
  permissions: DashboardPermissions;
}

export interface RenderedWidgetBase {
  widget_type: WidgetType;
  title: string | null;
  x: number;
  y: number;
  w: number;
  h: number;
  options: Record<string, unknown>;
  widget: WidgetSpec | null;
  error?: { code: string };
}

export interface RenderedWidget extends RenderedWidgetBase {
  widget_id: string;
}

export interface CompareState {
  requested: Compare;
  applied: Compare;
}

export interface DashboardDataResponse {
  dashboard_id: string;
  global_filters: GlobalFilters;
  compare: CompareState;
  widgets: RenderedWidget[];
}

export interface SharedDashboardResponse {
  name: string;
  description: string | null;
  global_filters: GlobalFilters;
  compare: CompareState;
  widgets: RenderedWidgetBase[];
}

export interface TemplateWidget {
  recipe_id: string;
  recipe_version: number;
  widget_type: WidgetType;
  title: string;
  params: WidgetParams;
  x: number;
  y: number;
  w: number;
  h: number;
}

export interface DashboardTemplate {
  template_id: string;
  version: number;
  name: string;
  description: string;
  widgets: TemplateWidget[];
}

export interface ShareLink {
  id: string;
  expires_at: string;
  revoked_at: string | null;
  created_by: string | null;
  created_at: string;
  active: boolean;
}

/** The create response is the only time the token is ever returned. */
export interface CreatedShareLink extends ShareLink {
  url: string;
  token: string;
}

export interface NewWidgetRequest {
  recipe_id: string;
  recipe_version: number;
  widget_type: WidgetType;
  title?: string;
  params: WidgetParams;
  x?: number;
  y?: number;
  w?: number;
  h?: number;
}
