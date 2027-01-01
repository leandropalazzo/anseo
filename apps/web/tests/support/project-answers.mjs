// API answers for the tests that use `cli-pages.tsx` and, through
// `fake-api.mjs`, for the hosted browser tests. Field names and value types
// follow the Rust types behind the paths (apps/api/src/routes,
// apps/api/src/setup_probe.rs, crates/analytics,
// crates/crawler-ingest/src/metrics.rs). The values are samples. The API does
// not give all of them today, for example the empty brand list, the tool list
// with only one tool and the `complete` ratio, see below.

export const RUN_ID = "01JWJ5V7M00000000000000RN1";

/** What the scheduler can store for a run of a provider that has no key. */
export const NO_KEY_MESSAGE = "no client registered for `openai`; run `anseo login openai`";

const RUN_PATH = `/api/runs/${RUN_ID}`;

/** The reads behind the run page. The API sends no `prompt_name` here, although
 *  the web type has one. */
function runAnswers({ status, error_kind, raw_response }) {
  const provider = { provider: "openai", provider_model_version: "gpt-4o" };
  return {
    [RUN_PATH]: {
      id: RUN_ID,
      prompt_id: "01JW00000000000000000000P1",
      ...provider,
      started_at: "2026-05-31T09:00:00Z",
      finished_at: "2026-05-31T09:00:05Z",
      status,
      error_kind,
      raw_response,
      request_parameters: { triggered_by: "schedule" },
    },
    [`${RUN_PATH}/mentions`]: [],
    [`${RUN_PATH}/citations`]: [],
    [`${RUN_PATH}/responses`]: [{ ...provider, status, raw_response }],
    [`${RUN_PATH}/provenance`]: [],
  };
}

const CRAWLER_WINDOW = {
  window_start: "2026-05-02T00:00:00Z",
  window_end: "2026-06-01T00:00:00Z",
};

// A project that has no data yet. Self-host names some CLI commands only in the
// empty states this produces. One run can be opened by its address; no list has it.
const EMPTY_PROJECT = {
  ...runAnswers({ status: "ok", error_kind: null, raw_response: { text: "an answer" } }),
  "/api/runs": { runs: [] },
  "/api/citations/summary": {
    domains: [],
    provider_breakdown: [],
    top_domains: [],
    growth_rate: null,
    window_days: 30,
    citation_score: {
      score: 0,
      total_citations: 0,
      distinct_domains: 0,
      quality_share: 0,
      growth_rate: null,
      volume_component: 0,
      diversity_component: 0,
      quality_component: 0,
    },
  },
  "/api/citations/trend": { trend: {} },
  "/api/visibility/overall": { brand: "Northwind", window_days: 7, matrix: [], trend: [] },
  "/api/visibility/sentiment": { window_days: 30, points: [] },
  "/api/visibility/trend": { points: [] },
  "/v1/alert-rules": { items: [] },
  "/v1/anomalies": { items: [], trace_id: "01JW00000000000000000000T1" },
  "/v1/audit/runs": { items: [] },
  // When the API answers this read, the list has the project's own brand. With no
  // brand and no runs, the Overview shows "No runs yet" in place of its KPI tiles,
  // as it does when there are no runs and this read fails.
  "/v1/brands": { items: [] },
  "/v1/crawlers/metrics": {
    ...CRAWLER_WINDOW,
    include_unverified: false,
    bots: [],
    top_paths: [],
    error_paths: [],
    trend: [],
  },
  "/v1/crawlers/ratio": { ...CRAWLER_WINDOW, state: "crawls_only", bots: [] },
  "/v1/mcp/calls": { calls: [] },
  // One of the API's tools.
  "/v1/mcp/tools": {
    tools: [
      {
        id: "get_visibility",
        sig: "(prompt: string, days: number = 7)",
        doc: "Return visibility trend points for a prompt.",
        category: "visibility",
      },
    ],
  },
  "/v1/prompts": [],
  "/v1/prompts/kpi-trend": { points: [] },
  "/v1/prompts/run-summary": { items: [], since: "2026-05-24T00:00:00Z" },
  "/v1/prompts/tag-summary": { items: [], since: "2026-05-24T00:00:00Z" },
  "/v1/recommendations": { items: [], next_cursor: null },
  "/v1/recommendations/intelligence": { by_kind: [] },
  "/v1/schedules": { schedules: [] },
  "/v1/setup/brand": {
    project_id: "01JW00000000000000000000B2",
    name: "Northwind",
    variants: [],
    competitors: [],
  },
  // As the hosted API answers: the state of the deployment is withheld.
  "/v1/setup/status": {
    postgres: {
      state: "unknown",
      schema_version: null,
      row_count_estimate: null,
      last_write_at: null,
    },
    clickhouse: { state: "unknown", url: null, row_count: null, etl_lag_seconds: null },
    worker: { state: "unknown", uptime_seconds: null, queue_depth: null },
    webhook_target: { configured: false, last_delivery_at: null, last_status: null },
    api_keys: ["openai", "anthropic", "gemini", "perplexity", "grok", "mistral", "openrouter"].map(
      (provider) => ({ provider, configured: false, last_used_at: null }),
    ),
    docker: { present: false, version: null },
  },
};

// For a project that has data: a failed run, and some of the reads for which the
// data mock (`e2e/mock-api-server.mjs`) has no answer of the right shape. In the
// hosted browser tests, `fake-api.mjs` sends the reads it cannot answer itself to
// the data mock.
const PROJECT_WITH_DATA = {
  ...runAnswers({
    status: "failed",
    error_kind: "provider_unauthorized",
    raw_response: { error_message: NO_KEY_MESSAGE },
  }),
  "/api/visibility/sentiment": {
    window_days: 30,
    points: [
      {
        prompt: "best-crm",
        provider: "openai",
        entity: "Northwind",
        day: "2026-05-31",
        positive: 3,
        neutral: 1,
        negative: 0,
        total: 4,
        positive_share: 0.75,
        neutral_share: 0.25,
        negative_share: 0,
        average_score: 80,
      },
    ],
  },
  "/v1/audit/runs": {
    items: [
      {
        id: "0197250e-0000-7000-8000-000000000001",
        target: "https://northwind.example",
        overall_score: 72,
        pages_crawled: 8,
        gate_passed: null,
        created_at: "2026-05-31T09:00:00+00:00",
      },
    ],
  },
  "/v1/crawlers/metrics": {
    ...CRAWLER_WINDOW,
    include_unverified: false,
    bots: [{ bot_id: "openai-gptbot", hits: 12, verified_hits: 12, error_hits: 1 }],
    top_paths: [
      { path: "/pricing", hits: 11, error_hits: 0 },
      { path: "/old", hits: 1, error_hits: 1 },
    ],
    error_paths: [{ path: "/old", hits: 1, error_hits: 1 }],
    trend: [{ day: "2026-05-31", hits: 12 }],
  },
  // `complete` is the other state the API's type has. Today the API builds this
  // answer with `crawls_only` and no ratio; the empty project has that state.
  "/v1/crawlers/ratio": {
    ...CRAWLER_WINDOW,
    state: "complete",
    bots: [
      {
        bot_id: "openai-gptbot",
        verified_crawl_hits: 12,
        attributed_referrals: 2,
        ratio: 6,
        state: "complete",
      },
    ],
  },
  "/v1/recommendations/intelligence": {
    by_kind: [
      { kind: "prompt_coverage_gap", surfaced: 4, acted: 2, dismissed: 1, adoption_rate: 0.5 },
    ],
  },
  "/v1/setup/brand": {
    project_id: "01JW00000000000000000000B1",
    name: "Northwind",
    variants: ["Northwind CRM"],
    competitors: [{ name: "Contoso", variants: [] }],
    site_url: "https://northwind.example",
  },
};

/**
 * The empty project's answer for a GET path (without its query), or `undefined`.
 * @param {string} pathname
 * @returns {unknown}
 */
export function emptyProjectAnswer(pathname) {
  return structuredClone(EMPTY_PROJECT[pathname]);
}

/**
 * The same for a project with data, or `undefined` for a path that is not in
 * `PROJECT_WITH_DATA`.
 * @param {string} pathname
 * @returns {unknown}
 */
export function projectWithDataAnswer(pathname) {
  return structuredClone(PROJECT_WITH_DATA[pathname]);
}
