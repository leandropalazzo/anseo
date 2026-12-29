// Stateful in-memory stand-in for the Story 69.1 (governed analytics) and 69.2
// (custom dashboards) API. Shapes mirror apps/api/src/routes/dashboards.rs,
// apps/api/src/routes/analytics_agent.rs and crates/analytics/src/semantic.
//
// Triggers: a dashboard name containing `__sparse__` renders time-series points
// that alternate between a value and null; one containing `__fail_layout__`
// makes layout saves return 500; a question containing `__trigger_429__` / `__trigger_503__`
// exercises the fair-use and unavailable paths. `__leak__` in a question makes
// the response expose a fake key and SQL, which the BFF must strip.
//
// Test-only caller simulation, by dashboard name. Responses carry the same
// `permissions` field and 403 envelope as the API.
//   `__viewer__`          may neither write nor see billing
//   `__no_billing__`      an operator: may write, may not see billing
//                         (also honoured in an Ask question)
//   `__share_rate_limited__` its public share view answers 429 rate_limited
//   `__no_permissions__`  the `permissions` field is left out

import { randomBytes, randomUUID } from "node:crypto";

const CATALOG_VERSION = "1.0.0";
const BRAND_ID = "0196f000-0000-7000-8000-000000000001";
const PROVIDERS = ["openai", "anthropic", "gemini", "perplexity", "grok", "mistral", "openrouter"];
const OWNED_DOMAINS = ["example.com", "docs.example.org"];
const WIDGET_TYPES = ["kpi", "time_series", "provider_bar", "citation_matrix", "readiness_scatter", "claim_gap_list"];
const AS_OF = "2026-05-31T09:00:00Z";

// ─── Catalog ─────────────────────────────────────────────────────────────────

const METRICS = {
  share_of_voice: "Share of mention runs that name the brand, out of all brand and competitor mention runs.",
  citation_count: "Citations recorded for the brand's prompts in the window.",
  successful_run_count: "Number of prompt runs with status ok in the window.",
  readiness_score: "Latest technical audit score of a domain.",
  run_credits_consumed: "Run Credits debited in the window.",
  claim_gap_count: "Claims that contradict or lack support from ground truth.",
  brand_mention_presence_rate: "Share of successful runs that name the brand.",
  brand_claim_count: "Claims about the brand in the window.",
  claim_gap_rate: "Share of claims that are gaps.",
  domain_citation_rate: "Share of successful runs citing an audited domain.",
  readiness_citation_correlation: "Pearson correlation of readiness and citation rate.",
  competitor_only_domain_count: "Domains cited for competitors only.",
  run_credit_burn_rate: "Run Credits consumed per day.",
  run_credits_remaining: "Run Credits left.",
  run_credit_days_to_exhaustion: "Days until Run Credits run out.",
  run_credit_margin_at_reset: "Run Credits projected to remain at reset.",
  competitor_domain_citations: "Citations of domains cited for competitors only.",
};

function metric(id) {
  return {
    metric_id: id,
    version: 1,
    display_name: id.replaceAll("_", " "),
    definition: METRICS[id],
    unit: "count",
    aggregation: "count",
    grain: "org x brand x provider x day",
  };
}

const PARAM = {
  brand_id: { type: "string", format: "uuid", description: "Brand to analyse." },
  window_days: { type: "integer", minimum: 1, maximum: 366, default: 30, description: "Length of the period in days." },
  end_date: { type: "string", format: "date", description: "Last UTC day (inclusive)." },
  providers: { type: "array", items: { type: "string", enum: PROVIDERS }, minItems: 1, description: "Restrict to these providers." },
  domain: { type: "string", maxLength: 253, description: "Restrict to one audited domain." },
  limit: { type: "integer", minimum: 1, maximum: 100, default: 25, description: "Maximum gap domains." },
};

function recipe(recipe_id, title, description, chart_type, params, metrics, rule = "last completed run") {
  return { recipe_id, title, description, chart_type, params, metrics, rule };
}

const RECIPES = [
  recipe("citation_drop_diagnostics", "Citation drop diagnostics", "Why citations dropped versus the previous period.", "line", ["brand_id", "window_days", "end_date", "providers"], ["citation_count", "successful_run_count", "brand_mention_presence_rate"]),
  recipe("citation_source_domain_gaps", "Citation source domain gaps", "Domains cited alongside competitors but never alongside the brand.", "table", ["brand_id", "window_days", "end_date", "providers", "limit"], ["competitor_only_domain_count", "competitor_domain_citations"]),
  recipe("claim_fact_check_gaps", "Claim fact-check gaps", "Claims that contradict or lack support from ground truth.", "list", ["brand_id", "window_days", "end_date"], ["brand_claim_count", "claim_gap_count", "claim_gap_rate"]),
  recipe("credit_burn_and_margin_forecast", "Run Credit burn and margin forecast", "Run Credit consumption and projected margin.", "area", ["window_days", "end_date"], ["run_credits_consumed", "run_credit_burn_rate", "run_credits_remaining", "run_credit_days_to_exhaustion", "run_credit_margin_at_reset"], "latest ledger entry or balance update"),
  recipe("provider_sov_comparison", "Share of voice by provider", "Share of voice by AI provider for the brand against competitors.", "bar", ["brand_id", "window_days", "end_date", "providers"], ["share_of_voice", "successful_run_count"]),
  recipe("readiness_vs_citation_correlation", "Readiness versus citation rate", "Technical readiness against citation rate per audited domain.", "scatter", ["brand_id", "window_days", "end_date", "domain"], ["readiness_score", "domain_citation_rate", "readiness_citation_correlation"], "last audit and last completed run"),
];

const BILLING_RECIPES = new Set(["credit_burn_and_margin_forecast"]);

const findRecipe = (id) => RECIPES.find((r) => r.recipe_id === id);

function recipeSummary(r) {
  return { recipe_id: r.recipe_id, version: 1, title: r.title, description: r.description, matched_topics: [] };
}

function recipeDetail(r) {
  const properties = Object.fromEntries(r.params.map((p) => [p, PARAM[p]]));
  const required = r.recipe_id === "citation_drop_diagnostics" ? ["window_days"] : [];
  const defaults = Object.fromEntries(
    r.params.filter((p) => PARAM[p].default !== undefined && !required.includes(p)).map((p) => [p, PARAM[p].default]),
  );
  return {
    catalog_version: CATALOG_VERSION,
    recipe_id: r.recipe_id,
    version: 1,
    title: r.title,
    description: r.description,
    topics: [],
    synonyms: [],
    parameter_schema: { type: "object", properties, required, additionalProperties: false },
    defaults,
    output_shape: { chart_type: r.chart_type, description: r.description },
    lineage: { metrics: r.metrics, sources: ["prompt_runs.id", "mentions.entity"], definitions: r.metrics.map(metric) },
    freshness_rule: r.rule,
  };
}

function searchRecipes(query) {
  const terms = (query ?? "").toLowerCase().split(/[^a-z0-9]+/).filter((t) => t.length > 3);
  if (!query?.trim()) return RECIPES;
  return RECIPES.map((r) => {
    const text = `${r.title} ${r.description}`.toLowerCase();
    return { r, score: terms.filter((t) => text.includes(t)).length };
  })
    .filter((x) => x.score > 0)
    .sort((a, b) => b.score - a.score || a.r.recipe_id.localeCompare(b.r.recipe_id))
    .map((x) => x.r);
}

// ─── Recipe execution ────────────────────────────────────────────────────────

function parameterReport(r, params) {
  const unused = Object.keys(params).filter((k) => !r.params.includes(k));
  const mismatches = [];
  const bad = (parameter, expected) => mismatches.push({ parameter, expected, message: `${parameter} is invalid` });
  const { window_days, providers, domain } = params;
  if (window_days != null && !(Number.isInteger(window_days) && window_days >= 1 && window_days <= 366)) {
    bad("window_days", "integer in [1, 366]");
  }
  if (providers != null && !(Array.isArray(providers) && providers.length > 0 && providers.every((p) => PROVIDERS.includes(p)))) {
    bad("providers", "non-empty array of allowed providers");
  }
  if (domain != null && !/^[a-z0-9-]+(\.[a-z0-9-]+)+$/i.test(domain)) bad("domain", "domain name");
  if (unused.length === 0 && mismatches.length === 0) return null;
  return { error: "invalid_parameters", message: "invalid parameters", missing_parameters: [], unused_parameters: unused, type_mismatches: mismatches };
}

const kpi = (metric_id, label, value, unit, delta = null) => ({ metric_id, label, value, unit, delta });

function shape(r, params) {
  const windowDays = params.window_days ?? 30;
  const providers = params.providers ?? ["openai", "anthropic", "perplexity"];
  const out = { series: [], kpi_summary: [], table: { columns: [], rows: [] }, x: ["x", "X", "category"], y: ["y", "Y", "number"] };
  const DAYS = ["2026-05-18", "2026-05-19", "2026-05-20", "2026-05-21", "2026-05-22", "2026-05-23", "2026-05-24"];

  if (r.recipe_id === "provider_sov_comparison") {
    const brand = windowDays === 7 ? 61.5 : windowDays === 90 ? 38 : 45.2;
    out.x = ["provider", "Provider", "category"];
    out.y = ["sov", "Share of voice", "percent"];
    out.series = [
      { id: "brand", label: "Acme", points: providers.map((p, i) => ({ x: p, y: brand + i })) },
      { id: "competitor:Globex", label: "Globex", points: providers.map((p, i) => ({ x: p, y: 100 - brand - i })) },
    ];
    out.kpi_summary = [kpi("share_of_voice", "Share of voice", brand, "percent", 2.5)];
    out.table = {
      columns: ["provider", "entity", "mention_runs", "share_of_voice"],
      rows: providers.flatMap((p, i) => [
        [p, "Acme", 12, brand + i],
        [p, "Globex", 14, 100 - brand - i],
      ]),
    };
  } else if (r.recipe_id === "citation_drop_diagnostics") {
    const CUR = [11, 14, 13, 16, 12, 9, 15];
    const PREV = [15, 16, 18, 17, 15, 14, 16];
    const points = (vals) => DAYS.map((date, i) => ({ x: i, date, y: vals[i] }));
    out.x = ["day_offset", "Day of period", "integer"];
    out.y = ["citations", "Citations", "number"];
    out.series = [
      { id: "current", label: "Current period", points: points(CUR) },
      { id: "previous", label: "Previous period", points: points(PREV) },
    ];
    out.kpi_summary = [
      kpi("citation_count", "Citations", windowDays * 3, "citations", -7),
      kpi("successful_run_count", "Successful runs", windowDays, "runs", 3),
      kpi("brand_mention_presence_rate", "Brand presence rate", 64, "percent", -1.5),
    ];
    out.table = { columns: ["dimension", "key", "previous", "current", "delta"], rows: [["provider", "openai", 20, 13, -7]] };
  } else if (BILLING_RECIPES.has(r.recipe_id)) {
    const burn = [4, 5, 6, 5, 7, 6, 8];
    out.x = ["day", "Day (UTC)", "date"];
    out.y = ["credits", "Run Credits", "number"];
    out.series = [{ id: "consumed", label: "Run Credits consumed", points: DAYS.map((day, i) => ({ x: day, y: burn[i] })) }];
    out.kpi_summary = [
      kpi("run_credits_consumed", "Run Credits consumed", 41, "credits"),
      kpi("run_credit_burn_rate", "Daily burn rate", 1.37, "credits_per_day"),
      kpi("run_credits_remaining", "Run Credits remaining", 320, "credits"),
      kpi("run_credit_days_to_exhaustion", "Days to exhaustion", 233.6, "days"),
      kpi("run_credit_margin_at_reset", "Projected margin at reset", 306, "credits"),
    ];
    out.table = { columns: ["engine_tier", "credits"], rows: [["standard", 41]] };
  } else if (r.recipe_id === "readiness_vs_citation_correlation") {
    out.x = ["readiness_score", "Readiness score", "number"];
    out.y = ["citation_rate", "Citation rate", "percent"];
    out.series = [{ id: "domains", label: "Audited domains", points: [{ x: 72, y: 34, domain: "example.com" }, { x: 88, y: 61, domain: "docs.example.org" }] }];
    out.kpi_summary = [
      kpi("readiness_citation_correlation", "Correlation", 0.62, "coefficient"),
      kpi("readiness_score", "Average readiness", 80, "score"),
      kpi("domain_citation_rate", "Average citation rate", 47.5, "percent"),
    ];
    out.table = {
      columns: ["domain", "readiness_score", "citing_runs", "total_runs", "citation_rate"],
      rows: [["example.com", 72, 17, 50, 34], ["docs.example.org", 88, 61, 100, 61]],
    };
  } else if (r.recipe_id === "claim_fact_check_gaps") {
    out.x = ["support", "Support", "category"];
    out.y = ["claims", "Claims", "number"];
    out.series = [{ id: "claims", label: "Claims by support", points: [{ x: "contradicted", y: 1 }, { x: "unsupported", y: 1 }, { x: "supported", y: 6 }] }];
    out.kpi_summary = [
      kpi("brand_claim_count", "Claims checked", 8, "claims"),
      kpi("claim_gap_count", "Claim gaps", 2, "claims"),
      kpi("claim_gap_rate", "Gap rate", 25, "percent"),
    ];
    out.table = {
      columns: ["claim", "provider", "support", "fact_key"],
      rows: [
        ["Acme has no free tier.", "openai", "contradicted", "pricing.free_tier"],
        ["Acme was founded in 2009.", "perplexity", "unsupported", null],
      ],
    };
  } else {
    out.x = ["domain", "Cited domain", "category"];
    out.y = ["citations", "Competitor citations", "number"];
    out.series = [{ id: "competitor_citations", label: "Competitor citations", points: [{ x: "news.example.net", y: 11 }, { x: "reviews.example.io", y: 6 }] }];
    out.kpi_summary = [
      kpi("competitor_only_domain_count", "Competitor-only domains", 2, "domains"),
      kpi("competitor_domain_citations", "Competitor citations", 17, "citations"),
    ];
    out.table = { columns: ["domain", "Globex", "total"], rows: [["news.example.net", 11, 11], ["reviews.example.io", 6, 6]] };
  }
  return out;
}

function widgetSpec(r, params) {
  const shaped = shape(r, params);
  const echoed = Object.fromEntries(Object.entries(params).filter(([k, v]) => r.params.includes(k) && v != null));
  return {
    widget_spec_version: 1,
    recipe_id: r.recipe_id,
    recipe_version: 1,
    catalog_version: CATALOG_VERSION,
    title: r.title,
    chart_type: r.chart_type,
    axes: {
      x: { field: shaped.x[0], label: shaped.x[1], type: shaped.x[2] },
      y: { field: shaped.y[0], label: shaped.y[1], type: shaped.y[2] },
    },
    series: shaped.series,
    kpi_summary: shaped.kpi_summary,
    table: shaped.table,
    lineage: {
      metrics: r.metrics,
      sources: ["prompt_runs.id", "mentions.entity"],
      definitions: r.metrics.map((id) => ({ metric_id: id, version: 1, definition: METRICS[id], grain: "org x brand x provider x day" })),
    },
    freshness: { as_of: AS_OF, rule: r.rule },
    parameters: echoed,
    provenance: { sql_hashes: ["sha256:mock"], row_count: 3, truncated: false, executed_at: new Date().toISOString() },
    status: "ok",
  };
}

function unavailableSpec(widget) {
  const axis = { field: "", label: "", type: "category" };
  return {
    widget_spec_version: 1,
    recipe_id: widget.recipe_id,
    recipe_version: widget.recipe_version,
    catalog_version: CATALOG_VERSION,
    title: widget.recipe_id,
    chart_type: "table",
    axes: { x: axis, y: axis },
    series: [],
    kpi_summary: [],
    table: { columns: [], rows: [] },
    lineage: { metrics: [], sources: [], definitions: [] },
    freshness: { as_of: null, rule: "unavailable" },
    parameters: widget.params,
    provenance: { sql_hashes: [], row_count: 0, truncated: false, executed_at: new Date().toISOString() },
    status: "source_unavailable",
    message: "This recipe is not available on this deployment.",
  };
}

/** Every other day had no runs, as the API reports it: `y: null`. */
const sparse = (spec) => ({
  ...spec,
  series: spec.series.map((s) => ({ ...s, points: s.points.map((p, i) => (i % 2 ? { ...p, y: null } : p)) })),
});

function renderWidget(widget, filters) {
  const r = findRecipe(widget.recipe_id);
  if (!r) return unavailableSpec(widget);
  const params = { ...widget.params };
  if (!r.params.includes("brand_id")) delete params.brand_id;
  for (const key of ["window_days", "end_date", "providers", "domain"]) {
    if (filters[key] != null && r.params.includes(key)) params[key] = filters[key];
  }
  const spec = widgetSpec(r, params);
  if (filters.compare && filters.compare !== "previous_period") {
    spec.kpi_summary = spec.kpi_summary.map((k) => ({ ...k, delta: null }));
    spec.series = spec.series.filter((s) => s.id !== "previous");
  }
  return spec;
}

// ─── Templates ───────────────────────────────────────────────────────────────

const SOV = "provider_sov_comparison";
const CITATIONS = "citation_drop_diagnostics";
const READINESS = "readiness_vs_citation_correlation";
const GAPS = "citation_source_domain_gaps";
const CLAIMS = "claim_fact_check_gaps";

const tw = (recipe_id, widget_type, title, window_days, [x, y, w, h]) => ({
  recipe_id,
  recipe_version: 1,
  widget_type,
  title,
  params: { window_days },
  x,
  y,
  w,
  h,
});

const TEMPLATES = [
  {
    template_id: "executive_overview",
    version: 1,
    name: "Executive Overview",
    description: "Share of voice, citations and readiness at a glance.",
    widgets: [
      tw(SOV, "kpi", "Share of Voice", 30, [0, 0, 4, 2]),
      tw(CITATIONS, "kpi", "Citations", 30, [4, 0, 4, 2]),
      tw(READINESS, "kpi", "Readiness Score", 90, [8, 0, 4, 2]),
      tw(CITATIONS, "time_series", "Citation Trend", 30, [0, 2, 8, 4]),
      tw(SOV, "provider_bar", "Provider Comparison", 30, [8, 2, 4, 4]),
    ],
  },
  {
    template_id: "multi_llm_sov",
    version: 1,
    name: "Multi-LLM Share of Voice",
    description: "How AI providers differ in citing you and your competitors.",
    widgets: [
      tw(SOV, "provider_bar", "Share of Voice by Provider", 30, [0, 0, 12, 4]),
      tw("provider_sov_trend", "time_series", "SoV Trend by Provider", 30, [0, 4, 12, 4]),
      tw(GAPS, "citation_matrix", "Citation Matrix by Competitor", 30, [0, 8, 12, 5]),
    ],
  },
  {
    template_id: "technical_readiness_apex_parity",
    version: 1,
    name: "Technical Readiness & Apex Parity",
    description: "Readiness audit scores against the citation rate of each audited domain.",
    widgets: [
      tw(READINESS, "kpi", "Readiness KPIs", 90, [0, 0, 12, 2]),
      tw(READINESS, "readiness_scatter", "Readiness vs Citation Rate", 90, [0, 2, 12, 5]),
      tw("apex_www_parity_evidence", "citation_matrix", "Apex / www Parity Evidence", 90, [0, 7, 12, 5]),
    ],
  },
  {
    template_id: "agency_client_report",
    version: 1,
    name: "Agency Client Report",
    description: "A client-ready summary of visibility, source gaps and claim accuracy.",
    widgets: [
      tw(SOV, "kpi", "Client Summary", 30, [0, 0, 12, 2]),
      tw(SOV, "provider_bar", "Share of Voice by Provider", 30, [0, 2, 12, 4]),
      tw(GAPS, "citation_matrix", "Citation Source Gaps", 30, [0, 6, 12, 5]),
      tw(CLAIMS, "claim_gap_list", "Claim Fact-Check Gaps", 30, [0, 11, 12, 5]),
    ],
  },
];

// ─── State and routing ───────────────────────────────────────────────────────

const dashboards = new Map();
const shareLinks = new Map();

const reply = (status, body, headers = {}) => ({ status, body, headers });
const fail = (status, error, message) => reply(status, { error, message });
const notFound = () => fail(404, "dashboard_not_found", "dashboard not found");
const now = () => new Date().toISOString();
const forbidden = (detail) => reply(403, { error: "auth_forbidden", message: detail, detail });
const DENIED = {
  write: "role viewer is not permitted to perform project_update",
  billing: "role operator is not permitted to perform billing_read",
  copy: "the dashboard includes a widget this operator is not permitted to copy or share",
  answer: "the answer needs data this operator is not permitted to read",
  share: "the dashboard includes a widget that needs a capability you lack",
};

const isViewer = (d) => d.name.includes("__viewer__");
const lacksBilling = (d) => isViewer(d) || d.name.includes("__no_billing__");
const permissionsFor = (d) => {
  const can_write = !isViewer(d);
  const can_view_billing = !lacksBilling(d);
  const allowed = can_write && (can_view_billing || !hasBillingWidget(d));
  return { can_write, can_view_billing, can_share: allowed, can_duplicate: allowed, permissions_unavailable: false };
};
/** A dashboard as the API returns it. */
const view = (d) => (d.name.includes("__no_permissions__") ? d : { ...d, permissions: permissionsFor(d) });
const hasBillingWidget = (d) => d.widgets.some((w) => BILLING_RECIPES.has(w.recipe_id));

const summary = (d) => {
  const { widgets, ...rest } = d;
  void widgets;
  return rest;
};

function newWidget(values) {
  return {
    id: randomUUID(),
    recipe_id: values.recipe_id,
    recipe_version: values.recipe_version ?? 1,
    params: values.params,
    widget_type: values.widget_type,
    title: values.title ?? null,
    x: values.x,
    y: values.y,
    w: values.w,
    h: values.h,
    options: values.options ?? {},
    created_at: now(),
    updated_at: now(),
  };
}

function bindParams(recipeId, params) {
  const r = findRecipe(recipeId);
  return r?.params.includes("brand_id") ? { brand_id: BRAND_ID, ...params } : { ...params };
}

function newDashboard({ name, description = null, template_id = null, global_filters = {}, widgets = [] }) {
  const dashboard = {
    id: randomUUID(),
    name,
    description,
    template_id,
    global_filters,
    is_pinned: false,
    pinned_at: null,
    created_by: null,
    updated_by: null,
    created_at: now(),
    updated_at: now(),
    widgets,
  };
  dashboards.set(dashboard.id, dashboard);
  return dashboard;
}

function checkFilters(filters) {
  const allowed = ["window_days", "end_date", "providers", "domain", "compare"];
  if (Object.keys(filters).some((k) => !allowed.includes(k))) {
    return fail(400, "invalid_global_filters", "unknown filter or wrong type");
  }
  const { compare, ...params } = filters;
  const report = parameterReport({ params: allowed }, params);
  if (report) return reply(400, report);
  if (compare != null && !["previous_period", "none"].includes(compare)) {
    return fail(400, "invalid_global_filters", "unknown filter or wrong type");
  }
  if (filters.domain && !OWNED_DOMAINS.includes(filters.domain)) {
    return fail(404, "domain_not_found", "domain not found");
  }
  return null;
}

const compareState = (filters) => {
  const requested = filters.compare ?? "previous_period";
  return { requested, applied: requested };
};

const brandsOf = (d) => new Set(d.widgets.map((w) => w.params?.brand_id).filter(Boolean));

const linkJson = ({ token, dashboard_id, pins, ...link }) => {
  void token;
  void dashboard_id;
  void pins;
  return { ...link, active: !link.revoked_at && Date.parse(link.expires_at) > Date.now() };
};

function dashboardRoutes(method, parts, data, searchParams) {
  const [root, id, action, childId] = parts;
  if (root === "dashboard-templates") return reply(200, { templates: TEMPLATES });

  if (!id) {
    if (method === "GET") {
      return reply(200, {
        dashboards: [...dashboards.values()].map((d) => ({
          ...summary(d),
          widget_count: d.widgets.length,
          ...(d.name.includes("__no_permissions__") ? {} : { permissions: permissionsFor(d) }),
        })),
        permissions: { can_write: true, can_view_billing: true },
      });
    }
    const template = TEMPLATES.find((t) => t.template_id === data.template_id);
    if (data.template_id && !template) return fail(400, "unknown_template", "unknown template_id");
    const name = (data.name ?? template?.name ?? "").trim();
    if (!name || name.length > 120) return fail(400, "invalid_name", "name must be 1 to 120 characters");
    const widgets = (template?.widgets ?? []).map((w) => newWidget({ ...w, params: findRecipe(w.recipe_id) ? bindParams(w.recipe_id, w.params) : { ...w.params, brand_id: BRAND_ID } }));
    return reply(
      201,
      view(newDashboard({ name, description: data.description ?? template?.description ?? null, template_id: data.template_id ?? null, widgets })),
    );
  }

  const dashboard = dashboards.get(id);
  if (!dashboard) return notFound();
  const touch = () => {
    dashboard.updated_at = now();
  };

  if (method !== "GET" && isViewer(dashboard)) return forbidden(DENIED.write);

  if (!action) {
    if (method === "GET") return reply(200, view(dashboard));
    if (method === "DELETE") {
      dashboards.delete(id);
      return reply(204, "");
    }
    if (data.name !== undefined && !String(data.name).trim()) return fail(400, "invalid_name", "name must be 1 to 120 characters");
    if (data.global_filters !== undefined) {
      const error = checkFilters(data.global_filters);
      if (error) return error;
      dashboard.global_filters = data.global_filters;
    }
    if (data.name !== undefined) dashboard.name = data.name.trim();
    if (data.description !== undefined) dashboard.description = data.description;
    touch();
    return reply(200, view(dashboard));
  }

  if (action === "duplicate") {
    if (lacksBilling(dashboard) && hasBillingWidget(dashboard)) return forbidden(DENIED.copy);
    return reply(
      201,
      view(newDashboard({
        name: `${dashboard.name} (copy)`,
        description: dashboard.description,
        template_id: dashboard.template_id,
        global_filters: { ...dashboard.global_filters },
        widgets: dashboard.widgets.map((w) => newWidget(w)),
      })),
    );
  }
  if (action === "pin" || action === "unpin") {
    dashboard.is_pinned = action === "pin";
    dashboard.pinned_at = dashboard.is_pinned ? now() : null;
    touch();
    return reply(200, view(dashboard));
  }
  if (action === "data") {
    let filters = { ...dashboard.global_filters };
    if (searchParams && [...searchParams.keys()].length > 0) {
      for (const key of searchParams.keys()) {
        if (!["window_days", "end_date", "providers", "domain", "compare", "override"].includes(key)) {
          return fail(400, "invalid_global_filters", "unknown filter or wrong type");
        }
      }
      const override = searchParams.get("override");
      if (override !== null && !["true", "1", "false", "0"].includes(override)) {
        return fail(400, "invalid_global_filters", "override must be a boolean");
      }
      const disabled = override === "false" || override === "0";
      if (disabled && [...searchParams.keys()].some((key) => key !== "override")) {
        return fail(400, "invalid_global_filters", "override=false cannot be combined with filter overrides");
      }
      // A session override replaces the saved set. Omitted keys are cleared.
      if (!disabled) filters = {};
      if (searchParams.has("window_days")) filters.window_days = Number(searchParams.get("window_days"));
      if (searchParams.has("end_date")) filters.end_date = searchParams.get("end_date");
      if (searchParams.has("providers")) filters.providers = searchParams.get("providers").split(",").filter(Boolean);
      if (searchParams.has("domain")) filters.domain = searchParams.get("domain");
      if (searchParams.has("compare")) filters.compare = searchParams.get("compare");
      const error = checkFilters(filters);
      if (error) return error;
    }
    return reply(200, {
      dashboard_id: id,
      global_filters: filters,
      compare: compareState(filters),
      widgets: dashboard.widgets.map((w) => ({
        widget_id: w.id,
        widget_type: w.widget_type,
        title: w.title,
        x: w.x,
        y: w.y,
        w: w.w,
        h: w.h,
        options: w.options,
        ...(lacksBilling(dashboard) && BILLING_RECIPES.has(w.recipe_id)
          ? { widget: null, error: { code: "billing_forbidden" } }
          : {
              widget:
                dashboard.name.includes("__sparse__") && w.widget_type === "time_series"
                  ? sparse(renderWidget(w, filters))
                  : renderWidget(w, filters),
            }),
      })),
    });
  }
  if (action === "layout") {
    if (dashboard.name.includes("__fail_layout__")) {
      return fail(500, "internal_error", "the request could not be completed");
    }
    if (!Array.isArray(data)) return fail(400, "invalid_request", "expected a JSON body");
    for (const p of data) {
      if (!(p.x >= 0 && p.w >= 1 && p.x + p.w <= 12 && p.y >= 0 && p.h >= 1 && p.h <= 24)) {
        return fail(400, "invalid_position", "position is out of range");
      }
      if (!dashboard.widgets.some((w) => w.id === p.widget_id)) {
        return fail(400, "unknown_widget", "the layout names a widget that is not on this dashboard");
      }
    }
    for (const { widget_id, x, y, w, h } of data) {
      Object.assign(dashboard.widgets.find((item) => item.id === widget_id), { x, y, w, h });
    }
    touch();
    return reply(200, view(dashboard));
  }
  if (action === "widgets") {
    if (childId) {
      const index = dashboard.widgets.findIndex((w) => w.id === childId);
      if (index < 0) return fail(404, "widget_not_found", "widget not found");
      if (method === "DELETE") {
        dashboard.widgets.splice(index, 1);
        touch();
        return reply(204, "");
      }
      Object.assign(dashboard.widgets[index], data, { updated_at: now() });
      return reply(200, dashboard.widgets[index]);
    }
    if (lacksBilling(dashboard) && BILLING_RECIPES.has(data.recipe_id)) return forbidden(DENIED.billing);
    const r = findRecipe(data.recipe_id);
    if (!r) return fail(400, "unknown_recipe", "unknown recipe_id");
    if (!WIDGET_TYPES.includes(data.widget_type)) return fail(400, "invalid_widget_type", "unknown widget_type");
    const report = parameterReport(r, data.params ?? {});
    if (report) return reply(400, report);
    const widget = newWidget({
      ...data,
      params: bindParams(r.recipe_id, data.params ?? {}),
      x: data.x ?? 0,
      y: data.y ?? dashboard.widgets.reduce((max, w) => Math.max(max, w.y + w.h), 0),
      w: data.w ?? 6,
      h: data.h ?? 4,
    });
    dashboard.widgets.push(widget);
    touch();
    return reply(201, widget);
  }
  if (action === "share-links") {
    if (childId) {
      const link = shareLinks.get(childId);
      if (!link || link.dashboard_id !== id || link.revoked_at) {
        return fail(404, "share_link_not_found", "share link not found");
      }
      link.revoked_at = now();
      return reply(204, "");
    }
    if (method === "GET") {
      return reply(200, { share_links: [...shareLinks.values()].filter((l) => l.dashboard_id === id).map(linkJson) });
    }
    if (lacksBilling(dashboard) && hasBillingWidget(dashboard)) return forbidden(DENIED.share);
    if (dashboard.name.includes("__share_conflict__")) {
      return fail(409, "share_conflict", "the dashboard changed while the share link was being created; retry");
    }
    const days = data.expires_in_days ?? 7;
    if (!(days >= 1 && days <= 30)) return fail(400, "invalid_expiry", "expires_in_days must be between 1 and 30");
    const link = {
      id: randomUUID(),
      dashboard_id: id,
      token: randomBytes(32).toString("base64url"),
      expires_at: new Date(Date.now() + days * 86_400_000).toISOString(),
      revoked_at: null,
      created_by: null,
      created_at: now(),
      // Pinned when the link is created, as the API does.
      pins: {
        global_filters: structuredClone(dashboard.global_filters),
        gated_widget_ids: new Set(dashboard.widgets.filter((w) => BILLING_RECIPES.has(w.recipe_id)).map((w) => w.id)),
        brand_ids: brandsOf(dashboard),
      },
    };
    shareLinks.set(link.id, link);
    return reply(201, { ...linkJson(link), url: `/api/v1/shared/dashboards/${link.token}`, token: link.token }, { "Cache-Control": "no-store" });
  }
  return notFound();
}

function shared(token) {
  const link = [...shareLinks.values()].find((l) => l.token === token);
  const dashboard = link && linkJson(link).active ? dashboards.get(link.dashboard_id) : undefined;
  const headers = { "Cache-Control": "no-store", "X-Robots-Tag": "noindex, nofollow", "Referrer-Policy": "no-referrer" };
  if (!dashboard) return reply(404, { error: "dashboard_not_found", message: "dashboard not found" }, headers);
  if (dashboard.name.includes("__share_rate_limited__")) {
    return reply(
      429,
      { error: "rate_limited", message: "too many requests for this shared dashboard; retry later" },
      { ...headers, "Retry-After": "3" },
    );
  }
  return reply(
    200,
    {
      name: dashboard.name,
      description: dashboard.description,
      global_filters: link.pins.global_filters,
      compare: compareState(link.pins.global_filters),
      widgets: dashboard.widgets.map((w) => {
        const filters = link.pins.global_filters;
        const recipe = findRecipe(w.recipe_id);
        const code =
          BILLING_RECIPES.has(w.recipe_id) && !link.pins.gated_widget_ids.has(w.id)
            ? "billing_forbidden"
            : recipe?.params.includes("brand_id") && !link.pins.brand_ids.has(w.params.brand_id)
              ? "brand_forbidden"
              : null;
        if (code) {
          return { widget_type: w.widget_type, title: null, x: w.x, y: w.y, w: w.w, h: w.h, options: {}, widget: null, error: { code } };
        }
        const spec = renderWidget(w, filters);
        const { brand_id, ...parameters } = spec.parameters;
        void brand_id;
        return { widget_type: w.widget_type, title: w.title, x: w.x, y: w.y, w: w.w, h: w.h, options: w.options, widget: { ...spec, parameters } };
      }),
    },
    headers,
  );
}

function ask(data, headers) {
  const question = typeof data.question === "string" ? data.question.trim() : "";
  if (!question || question.length > 2000) {
    return fail(400, "invalid_request", "expected {\"question\": string} with 1 to 2000 characters");
  }
  if (question.includes("__trigger_429__") || headers["x-test-fair-use-429"] === "1") {
    return reply(
      429,
      {
        error: "analytics_fair_use_limit_exceeded",
        message: "your organization has reached its Analytics Agent question limit",
        retry_after_seconds: 45,
        credits_charged: 0,
      },
      { "Retry-After": "45" },
    );
  }
  if (question.includes("__trigger_503__")) {
    return fail(503, "analytics_llm_unavailable", "the Analytics Agent is unavailable; governed recipes can still be run directly");
  }
  const fair_use = { limit: 60, remaining: 59, reset_at: AS_OF, daily_limit: 500, daily_remaining: 499, daily_reset_at: AS_OF };
  if (question.includes("xyzzy")) {
    return reply(200, {
      status: "no_match",
      answer: "No governed analysis matches this question.",
      widget: null,
      lineage: null,
      credits_charged: 0,
      fair_use,
      suggested_recipes: RECIPES.slice(0, 3).map(({ recipe_id, title }) => ({ recipe_id, title })),
    });
  }
  const r = searchRecipes(question).find((x) => x.recipe_id === SOV) ?? searchRecipes(question)[0] ?? findRecipe(SOV);
  const widget = widgetSpec(r, bindParams(r.recipe_id, { window_days: 30 }));
  return reply(200, {
    status: "ok",
    answer: "Across providers, Acme holds 45.2% share of voice, up 2.5 points on the previous period.",
    widget,
    lineage: widget.lineage,
    credits_charged: 0,
    fair_use,
    suggested_recipes: [],
  });
}

function analyticsRoutes(method, parts, data, searchParams, headers) {
  const [, section, id, action] = parts;
  if (section === "ask") {
    const question = String(data.question ?? "");
    const out = question.includes("__no_billing__") && /billing|credit/i.test(question) ? forbidden(DENIED.answer) : ask(data, headers);
    if (!question.includes("__leak__")) return out;
    // Simulates an upstream that exposes a key and raw SQL.
    const leaked = " key sk-mockmockmockmock query SELECT secret FROM leaked_fixture_table";
    const field = out.status === 200 ? "answer" : "message";
    return { ...out, body: { ...out.body, [field]: out.body[field] + leaked, sql: "SELECT secret FROM leaked_fixture_table" } };
  }
  if (section === "metrics") return reply(200, { catalog_version: CATALOG_VERSION, metrics: Object.keys(METRICS).map(metric) });
  if (!id) {
    return reply(200, { catalog_version: CATALOG_VERSION, recipes: searchRecipes(searchParams.get("query")).map(recipeSummary) });
  }
  const r = findRecipe(id);
  if (!r) return fail(404, "recipe_not_found", "unknown recipe");
  if (action !== "run") return reply(200, recipeDetail(r));
  const params = data.parameters ?? {};
  const report = parameterReport(r, params);
  if (report) return reply(400, report);
  if (params.domain && !OWNED_DOMAINS.includes(params.domain)) return fail(404, "domain_not_found", "domain not found");
  return reply(200, widgetSpec(r, bindParams(r.recipe_id, params)));
}

/**
 * Handle a dashboards or governed-analytics request. Returns
 * `{ status, body, headers }`, or undefined for any other path.
 */
export function handleDashboards({ method, pathname, searchParams, headers, body }) {
  const parts = pathname.split("/").filter(Boolean).map(decodeURIComponent);
  if (parts.shift() !== "v1") return undefined;
  if (parts[0] === "shared") return shared(parts[2]);
  const analytics = parts[0] === "analytics" && ["ask", "recipes", "metrics"].includes(parts[1]);
  if (!analytics && parts[0] !== "dashboards" && parts[0] !== "dashboard-templates") return undefined;

  let data = {};
  if (body) {
    try {
      data = JSON.parse(body);
    } catch {
      return fail(400, "invalid_request", "expected a JSON body");
    }
  }
  if (analytics) return analyticsRoutes(method, parts, data, searchParams, headers);

  return dashboardRoutes(method, parts, data, searchParams);
}
