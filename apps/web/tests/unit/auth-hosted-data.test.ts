// @vitest-environment node
// Story 66.2: hosted users see only what the API returned, never sample or
// synthesized data, and a change never lands on a project they did not pick.

import { renderToStaticMarkup } from "react-dom/server";
import { afterAll, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";

import {
  cookieWrites,
  request,
  serve,
  sessionCookie,
  startHosted,
  stubSelfHost,
  throughProxy,
  type Hosted,
} from "../support/hosted";

vi.mock("next/headers", async () => (await import("../support/hosted")).nextHeaders);

let hosted: Hosted;
beforeAll(async () => {
  hosted = await startHosted();
});
afterAll(() => hosted.close());
beforeEach(() => {
  hosted.api.state.requests.length = 0;
  hosted.api.state.override = null;
});

const signIn = async (path: string, extra: Record<string, string> = {}) => {
  const { sealed } = await sessionCookie(hosted, "alice");
  const cookies = new Map(Object.entries({ "wos-session": sealed, ...extra }));
  await throughProxy(request(path, { cookies }));
};

const runsAnswer = (status: number, body: unknown) => {
  hosted.api.state.override = (call) => (call.path === "/api/runs" ? { status, body } : null);
};

const renderRuns = async () => {
  const { default: RunsPage } = await import("@/app/runs/page");
  return renderToStaticMarkup(await RunsPage());
};

const rows = (html: string) => html.match(/href="\/runs\//g)?.length ?? 0;

const LIVE_RUN = {
  id: "run_live_1",
  prompt_name: "live-prompt",
  provider: "openai",
  provider_model_version: "model-x",
  started_at: "2026-12-30T08:00:00Z",
  status: "ok",
  error_kind: null,
};

describe("hosted /runs", () => {
  it.each([403, 500])("shows no run at all when the API answers %i", async (status) => {
    await signIn("/runs");
    runsAnswer(status, { error: "refused" });
    const html = await renderRuns();
    expect(html).toContain("Runs could not be loaded");
    expect(html).not.toContain("runs-table");
    expect(rows(html)).toBe(0);
  });

  it("leaves the values the API does not report empty", async () => {
    await signIn("/runs");
    runsAnswer(200, { runs: [LIVE_RUN] });
    const html = await renderRuns();
    expect(rows(html)).toBe(1);
    // rank, mentions, latency and tokens
    expect(html.match(/>—</g)).toHaveLength(4);
    expect(html).not.toContain("1.80s");
  });
});

describe("self-host /runs", () => {
  it("keeps the sample rows when the API fails", async () => {
    const restore = stubSelfHost(hosted);
    serve(new Headers());
    runsAnswer(500, {});
    const html = await renderRuns();
    restore();
    expect(rows(html)).toBeGreaterThan(0);
  });
});

describe("Overview and the CLI", () => {
  const renderOverview = async () => {
    const { default: OverviewPage } = await import("@/app/page");
    return renderToStaticMarkup(await OverviewPage());
  };

  // A project with no runs: every list the API returns is empty, so each empty
  // state that could name a command is on the page.
  const noData = () => {
    hosted.api.state.override = () => ({
      status: 200,
      body: { items: [], runs: [], domains: [], matrix: [], points: [] },
    });
  };

  it("shows a hosted user no CLI card and no command", async () => {
    await signIn("/");
    noData();
    const html = await renderOverview();
    expect(html).toContain("overview-page");
    expect(html).toContain("No runs yet");
    expect(html).toContain("appear once a prompt run has finished");
    expect(html).not.toContain("CLI ⇄ Web ⇄ MCP");
    // The CLI name is lower case; the product name is not.
    expect(html).not.toMatch(/anseo (prompt|report|run)\b/);
    expect(html).not.toMatch(/\bCLI\b/);
  });

  it("shows a self-host user the card with the current command name", async () => {
    const restore = stubSelfHost(hosted);
    serve(new Headers());
    noData();
    const html = await renderOverview();
    restore();
    expect(html).toContain("CLI ⇄ Web ⇄ MCP");
    expect(html).toContain("anseo prompt run --prompt vector-db");
    expect(html).toContain("anseo report generate --window 7d");
    expect(html).toContain("run a prompt (anseo prompt run) to populate KPIs");
    expect(html).toContain("anseo prompt run · then refresh");
    expect(html).toContain("Run a prompt (anseo prompt run) to populate the last-7-day window.");
  });
});

describe("demo mode", () => {
  it.each([
    ["workos", false],
    ["workos ", false],
    ["workos\r", false],
    [" workos\r\n", false],
    ["", true],
  ])("with auth mode %j is %j", async (mode, expected) => {
    vi.stubEnv("ANSEO_DEMO", "1");
    vi.stubEnv("ANSEO_WEB_AUTH_MODE", mode);
    vi.resetModules();
    const { IS_DEMO } = await import("@/lib/data-source");
    vi.stubEnv("ANSEO_DEMO", "");
    vi.stubEnv("ANSEO_WEB_AUTH_MODE", "workos");
    vi.resetModules();
    expect(IS_DEMO).toBe(expected);
  });
});

describe("a selected project that is no longer visible", () => {
  const stale = { anseo_project: "beta-brand" };

  /** As when the cookie reaches a handler: the API proxy does not rewrite it. */
  const call = async (method: string, path: string) => {
    await signIn("/api/schedules", stale);
    hosted.api.state.requests.length = 0;
    const { apiFetch } = await import("@/lib/auth/upstream");
    return apiFetch(path, { method, json: true, body: method === "GET" ? undefined : "{}" });
  };

  it.each(["POST", "PUT", "PATCH", "DELETE"])("refuses %s and clears the cookie", async (method) => {
    const response = await call(method, "/v1/schedules");
    expect(response.status).toBe(409);
    expect(await response.json()).toMatchObject({ error: "project_unavailable" });
    expect(hosted.api.state.requests.filter((r) => r.path === "/v1/schedules")).toHaveLength(0);
    expect(cookieWrites().findLast((w) => w.name === "anseo_project")?.value).toBe("");
  });

  it.each([
    ["GET", "/v1/schedules"],
    ["POST", "/v1/projects"],
  ])("still allows %s %s", async (method, path) => {
    expect((await call(method, path)).status).toBe(200);
  });
});

describe("a refusal passed to the browser", () => {
  it("carries the status and body but no upstream header", async () => {
    await signIn("/api/projects/select", { anseo_project: "alpha-brand" });
    hosted.api.state.override = () => ({
      status: 409,
      body: { error: "organization_selection_required" },
      headers: { "X-Internal": "upstream", "Set-Cookie": "upstream=1" },
    });
    const { GET } = await import("@/app/api/projects/select/route");
    const response = await GET(request("/api/projects/select"));
    expect(response.status).toBe(409);
    expect(await response.json()).toEqual({ error: "organization_selection_required" });
    expect(response.headers.get("cache-control")).toBe("no-store");
    expect(response.headers.get("x-internal")).toBeNull();
    expect(response.headers.getSetCookie()).toEqual([]);
  });
});
