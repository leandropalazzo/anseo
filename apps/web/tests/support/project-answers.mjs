// API answers for the component tests and, through `fake-api.mjs`, the hosted
// browser tests.

export const EMPTY_PROJECT_RUN_ID = "01JRUN0000000000000000OK01";

const RUN_PATH = `/api/runs/${EMPTY_PROJECT_RUN_ID}`;

// A project that has no data yet, apart from one run. Self-host names most CLI
// commands in the empty states this produces.
const EMPTY_PROJECT = {
  [RUN_PATH]: {
    id: EMPTY_PROJECT_RUN_ID,
    prompt_id: "01JPROMPT00000000000000001",
    prompt_name: "best-crm",
    provider: "openai",
    provider_model_version: "gpt-4o",
    started_at: "2026-05-31T09:00:00Z",
    finished_at: "2026-05-31T09:00:05Z",
    status: "ok",
    error_kind: null,
    raw_response: { text: "an answer" },
    request_parameters: {},
  },
  [`${RUN_PATH}/mentions`]: [],
  [`${RUN_PATH}/citations`]: [],
  [`${RUN_PATH}/responses`]: [],
  [`${RUN_PATH}/provenance`]: [],
  "/api/runs": { runs: [] },
  "/api/citations/summary": { domains: [] },
  "/api/citations/trend": { trend: {} },
  "/api/visibility/overall": { brand: "Northwind", window_days: 7, matrix: [], trend: [] },
  "/api/visibility/sentiment": { points: [] },
  "/api/visibility/trend": { points: [] },
  "/v1/alert-rules": { items: [] },
  "/v1/anomalies": { items: [] },
  "/v1/audit/runs": { items: [] },
  "/v1/brands": { items: [] },
  "/v1/crawlers/metrics": { bots: [], top_paths: [] },
  "/v1/crawlers/ratio": { state: "ok", bots: [] },
  "/v1/mcp/calls": { calls: [] },
  "/v1/mcp/tools": {
    tools: [
      {
        id: "get_visibility",
        sig: "(prompt: string)",
        doc: "Return visibility trend points for a prompt.",
        category: "visibility",
      },
    ],
  },
  "/v1/prompts": [],
  "/v1/prompts/kpi-trend": { points: [] },
  "/v1/prompts/run-summary": { items: [] },
  "/v1/prompts/tag-summary": { items: [] },
  "/v1/recommendations": { items: [], next_cursor: null },
  "/v1/recommendations/intelligence": { by_kind: [] },
  "/v1/schedules": { schedules: [] },
  "/v1/setup/brand": { name: "Northwind", variants: [], competitors: [], site_url: null },
  "/v1/setup/status": { api_keys: [] },
};

// Reads the data mock (`e2e/mock-api-server.mjs`) answers with `{}`, for a
// project that has data.
const NOT_IN_DATA_MOCK = {
  "/api/visibility/sentiment": {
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
        id: "audit-1",
        target: "https://northwind.example",
        overall_score: 72,
        pages_crawled: 8,
        gate_passed: null,
        created_at: "2026-05-31T09:00:00Z",
      },
    ],
  },
  "/v1/crawlers/metrics": {
    bots: [{ bot_id: "GPTBot", hits: 12, verified_hits: 11, error_hits: 1 }],
    top_paths: [{ path: "/pricing", hits: 5, error_hits: 0 }],
  },
  "/v1/crawlers/ratio": {
    state: "ok",
    bots: [{ bot_id: "GPTBot", verified_crawl_hits: 11, attributed_referrals: 2, ratio: 5.5 }],
  },
  "/v1/recommendations/intelligence": {
    by_kind: [{ kind: "content_gap", surfaced: 4, acted: 2, dismissed: 1, adoption_rate: 0.5 }],
  },
  "/v1/setup/brand": {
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
 * The same for a project with data, where the data mock has nothing.
 * @param {string} pathname
 * @returns {unknown}
 */
export function projectWithDataAnswer(pathname) {
  return structuredClone(NOT_IN_DATA_MOCK[pathname]);
}
