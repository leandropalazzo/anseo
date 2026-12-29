import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { AskDrawer } from "@/components/dashboards/ask-drawer";
import { makeSpec, RECIPE } from "./dashboard-fixtures";

const json = (status: number, body: unknown, headers: Record<string, string> = {}) =>
  new Response(JSON.stringify(body), { status, headers });

type Call = { method: string; path: string; body: unknown };
let calls: Call[] = [];
let askReply: () => Response;

const okAnswer = (answer = "Acme holds 45.2% share of voice.") =>
  json(200, {
    status: "ok",
    answer,
    widget: makeSpec(),
    lineage: makeSpec().lineage,
    credits_charged: 0,
    fair_use: {},
    suggested_recipes: [],
  });

beforeEach(() => {
  calls = [];
  askReply = () => okAnswer();
  vi.stubGlobal("fetch", async (path: string, init: RequestInit = {}) => {
    const method = init.method ?? "GET";
    calls.push({ method, path, body: init.body ? JSON.parse(String(init.body)) : undefined });
    if (path === "/api/analytics/ask") return askReply();
    if (path.endsWith("/run")) return json(200, makeSpec());
    if (path.startsWith("/api/analytics/recipes/")) return json(200, RECIPE);
    if (path.startsWith("/api/analytics/recipes")) {
      return json(200, {
        catalog_version: "1.0.0",
        recipes: [{ recipe_id: RECIPE.recipe_id, version: 1, title: RECIPE.title, description: "d", matched_topics: [] }],
      });
    }
    if (path === "/api/dashboards" && method === "GET") {
      return json(200, { dashboards: [{ id: "d1", name: "Board one", widget_count: 0 }] });
    }
    return json(201, { id: "w1" });
  });
});

afterEach(() => {
  cleanup();
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

const open = (canWrite = true) => render(<AskDrawer open onClose={() => {}} canWrite={canWrite} />);

function ask(question = "compare my share of voice across providers") {
  fireEvent.change(screen.getByLabelText("Your question"), { target: { value: question } });
  fireEvent.click(screen.getByRole("button", { name: "Ask" }));
}

const badge = () => expect(screen.getByTestId("credit-badge")).toHaveTextContent("0 Run Credits (included fair-use)");
const asks = () => calls.filter((c) => c.path === "/api/analytics/ask");

describe("AskDrawer", () => {
  it("answers with ranked recipes, a preview and lineage", async () => {
    open();
    badge();
    ask();
    expect(await screen.findByTestId("answer-text")).toHaveTextContent("45.2%");
    badge();
    expect(await screen.findByText("Matching recipes, best first")).toBeInTheDocument();
    const panel = await screen.findByTestId("recipe-panel");
    expect(within(panel).getByTestId("lineage-badge")).toHaveTextContent("provider_sov_comparison v1");
    expect(within(panel).getByTestId("widget-preview")).toBeInTheDocument();
    expect(calls.some((c) => c.path.startsWith("/api/analytics/recipes?q="))).toBe(true);
  });

  it("searches and runs a recipe directly with edited parameters", async () => {
    open();
    fireEvent.click(screen.getByRole("button", { name: "Browse governed recipes" }));
    fireEvent.click(await screen.findByRole("button", { name: /Share of voice by provider/ }));
    fireEvent.change(await screen.findByLabelText("Window (days)"), { target: { value: "7" } });
    fireEvent.click(screen.getByRole("button", { name: "Run recipe" }));
    await screen.findByTestId("widget-preview");
    expect(calls.find((c) => c.path.endsWith("/run"))?.body).toEqual({ parameters: { window_days: 7 } });
    expect(asks()).toHaveLength(0);
  });

  it("marks edits as unapplied until the recipe is rerun, and pins what was previewed", async () => {
    const note = "Changes not applied yet. Run the recipe to update the result.";
    open();
    ask();
    await screen.findByTestId("widget-preview");
    expect(screen.queryByText(note)).toBeNull();
    const days = screen.getByLabelText("Window (days)");
    fireEvent.change(days, { target: { value: "7" } });
    expect(screen.getByText(note)).toHaveAttribute("role", "status");
    fireEvent.change(days, { target: { value: "30" } });
    expect(screen.queryByText(note)).toBeNull();

    fireEvent.change(days, { target: { value: "7" } });
    fireEvent.click(screen.getByRole("button", { name: "Pin to Dashboard" }));
    fireEvent.click(await screen.findByRole("button", { name: "Pin widget" }));
    await screen.findByText("Pinned to Board one.");
    expect(calls.find((c) => c.path === "/api/dashboards/d1/widgets")?.body).toMatchObject({
      params: { window_days: 30 },
    });

    fireEvent.click(screen.getByRole("button", { name: "Run recipe" }));
    await screen.findByTestId("widget-preview");
    expect(screen.queryByText(note)).toBeNull();
  });

  it("says what a blank end date and no providers mean", async () => {
    const original = globalThis.fetch;
    vi.stubGlobal("fetch", async (path: string, init: RequestInit = {}) => {
      if (String(path).startsWith("/api/analytics/recipes/") && !String(path).endsWith("/run")) {
        return json(200, {
          ...RECIPE,
          parameter_schema: {
            ...RECIPE.parameter_schema,
            properties: {
              end_date: { type: "string", format: "date" },
              providers: { type: "array", items: { type: "string", enum: ["openai"] } },
            },
          },
        });
      }
      return original(path, init);
    });
    open();
    ask();
    expect(await screen.findByLabelText("End date")).toHaveAccessibleDescription("Leave blank to use today.");
    expect(screen.getByRole("group", { name: "Providers" })).toHaveAccessibleDescription(
      "Select none to include all providers.",
    );
  });

  it("pins only the recipe binding, accepted parameters and title", async () => {
    askReply = () =>
      json(200, {
        status: "ok",
        answer: "Acme holds 45.2% share of voice.",
        widget: makeSpec({ parameters: { window_days: 30, series: "[45.2]", rows: 3 } }),
        lineage: makeSpec().lineage,
        credits_charged: 0,
        fair_use: {},
        suggested_recipes: [],
      });
    open();
    ask();
    fireEvent.click(await screen.findByRole("button", { name: "Pin to Dashboard" }));
    fireEvent.click(await screen.findByRole("button", { name: "Pin widget" }));
    expect(await screen.findByText("Pinned to Board one.")).toBeInTheDocument();
    expect(calls.find((c) => c.path === "/api/dashboards/d1/widgets")?.body).toEqual({
      recipe_id: "provider_sov_comparison",
      recipe_version: 1,
      widget_type: "provider_bar",
      title: "Share of voice by provider",
      params: { window_days: 30 },
    });
  });

  it("pins the governed result to a chosen dashboard", async () => {
    open();
    ask();
    fireEvent.click(await screen.findByRole("button", { name: "Pin to Dashboard" }));
    fireEvent.click(await screen.findByRole("button", { name: "Pin widget" }));
    expect(await screen.findByText("Pinned to Board one.")).toBeInTheDocument();
    expect(calls.find((c) => c.path === "/api/dashboards/d1/widgets")?.body).toEqual({
      recipe_id: "provider_sov_comparison",
      recipe_version: 1,
      widget_type: "provider_bar",
      title: "Share of voice by provider",
      params: { brand_id: "0196f000-0000-7000-8000-000000000001", window_days: 30 },
    });
  });

  it.each([500, 503])("drops the previous widget when the new answer's recipe read fails with %s", async (status) => {
    open();
    ask();
    await screen.findByTestId("recipe-panel");
    expect(screen.getByRole("button", { name: "Pin to Dashboard" })).toBeInTheDocument();

    const original = globalThis.fetch;
    vi.stubGlobal("fetch", async (path: string, init: RequestInit = {}) => {
      if (String(path).startsWith("/api/analytics/recipes/")) {
        return json(status, { error: "recipe_unavailable", message: "Recipe could not be read." });
      }
      return original(path, init);
    });
    askReply = () => okAnswer("A different answer about citations.");
    ask("which domains cite acme");

    await waitFor(() => expect(screen.getByTestId("answer-text")).toHaveTextContent("A different answer about citations."));
    expect(await screen.findByRole("alert")).toHaveTextContent("The answer arrived, but its recipe could not be loaded.");
    expect(screen.queryByTestId("recipe-panel")).toBeNull();
    expect(screen.queryByRole("button", { name: "Pin to Dashboard" })).toBeNull();
    expect(screen.queryByTestId("unavailable-notice")).toBeNull();
  });

  function deferred<T>() {
    let resolve!: (value: T) => void;
    let reject!: (reason?: unknown) => void;
    const promise = new Promise<T>((res, rej) => {
      resolve = res;
      reject = rej;
    });
    return { promise, resolve, reject };
  }

  it.each(["success", "failure"])("ignores an older recipe run that ends in %s after a newer question", async (outcome) => {
    const original = globalThis.fetch;
    const oldRun = deferred<Response>();
    vi.stubGlobal("fetch", async (path: string, init: RequestInit = {}) => {
      if (String(path).endsWith("/run")) return oldRun.promise;
      return original(path, init);
    });
    open();
    fireEvent.click(screen.getByRole("button", { name: "Browse governed recipes" }));
    fireEvent.click(await screen.findByRole("button", { name: /Share of voice by provider/ }));
    fireEvent.click(await screen.findByRole("button", { name: "Run recipe" }));

    fireEvent.click(screen.getByRole("button", { name: "Ask a question" }));
    askReply = () =>
      json(200, {
        status: "no_match",
        answer: "",
        widget: null,
        lineage: null,
        credits_charged: 0,
        fair_use: {},
        suggested_recipes: [],
      });
    ask("a newer question");
    expect(await screen.findByText("No governed analysis matches")).toBeInTheDocument();

    await act(async () => {
      if (outcome === "success") oldRun.resolve(json(200, makeSpec()));
      else oldRun.reject(new Error("old run failed"));
    });

    expect(screen.getByText("No governed analysis matches")).toBeInTheDocument();
    expect(screen.queryByTestId("recipe-panel")).toBeNull();
    expect(screen.queryByRole("button", { name: "Pin to Dashboard" })).toBeNull();
    expect(screen.queryByRole("alert")).toBeNull();
  });

  it("ignores an older answer when a newer recipe selection finishes first", async () => {
    const original = globalThis.fetch;
    const oldAsk = deferred<Response>();
    vi.stubGlobal("fetch", async (path: string, init: RequestInit = {}) => {
      if (path === "/api/analytics/ask") return oldAsk.promise;
      return original(path, init);
    });
    open();
    ask();
    fireEvent.click(screen.getByRole("button", { name: "Browse governed recipes" }));
    fireEvent.click(await screen.findByRole("button", { name: /Share of voice by provider/ }));
    await screen.findByTestId("recipe-panel");

    await act(async () => {
      oldAsk.resolve(okAnswer("An older answer."));
    });

    expect(screen.getByTestId("recipe-panel")).toBeInTheDocument();
    expect(screen.queryByTestId("widget-preview")).toBeNull();
    expect(screen.queryByRole("button", { name: "Pin to Dashboard" })).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Ask a question" }));
    expect(screen.queryByText("An older answer.")).toBeNull();
    expect(screen.getByRole("button", { name: "Ask" })).toBeEnabled();
  });

  it("cannot pin a previous result while a newer request is pending", async () => {
    open();
    ask();
    await screen.findByRole("button", { name: "Pin to Dashboard" });

    const original = globalThis.fetch;
    const next = deferred<Response>();
    vi.stubGlobal("fetch", async (path: string, init: RequestInit = {}) => {
      if (path === "/api/analytics/ask") return next.promise;
      return original(path, init);
    });
    ask("another question");
    expect(screen.queryByRole("button", { name: "Pin to Dashboard" })).toBeNull();

    await act(async () => {
      next.resolve(okAnswer("A newer answer."));
    });
    expect(await screen.findByRole("button", { name: "Pin to Dashboard" })).toBeInTheDocument();
    expect(screen.getByTestId("answer-text")).toHaveTextContent("A newer answer.");
  });

  it("does not add a stale widget when a newer question starts while pinning creates a dashboard", async () => {
    const original = globalThis.fetch;
    const creation = deferred<Response>();
    vi.stubGlobal("fetch", async (path: string, init: RequestInit = {}) => {
      if (path === "/api/dashboards" && init.method === "POST") {
        calls.push({ method: "POST", path, body: undefined });
        return creation.promise;
      }
      return original(path, init);
    });
    open();
    ask();
    fireEvent.click(await screen.findByRole("button", { name: "Pin to Dashboard" }));
    fireEvent.change(await screen.findByRole("combobox", { name: "Dashboard" }), {
      target: { value: "__new__" },
    });
    fireEvent.change(screen.getByLabelText("New dashboard name"), { target: { value: "New board" } });
    fireEvent.click(screen.getByRole("button", { name: "Pin widget" }));
    await waitFor(() => expect(calls.some((c) => c.path === "/api/dashboards" && c.method === "POST")).toBe(true));

    askReply = () => okAnswer("The latest answer.");
    ask("a later question");
    await waitFor(() => expect(screen.getByTestId("answer-text")).toHaveTextContent("The latest answer."));
    await screen.findByRole("button", { name: "Pin to Dashboard" });

    await act(async () => {
      creation.resolve(json(201, { id: "created", name: "New board" }));
    });
    expect(calls.filter((c) => c.path.endsWith("/widgets"))).toHaveLength(0);
    expect(screen.getByTestId("answer-text")).toHaveTextContent("The latest answer.");
  });

  it.each<[string, () => Response]>([
    ["429", () => json(429, { error: "analytics_fair_use_limit_exceeded", message: "limit", retry_after_seconds: 45 })],
    ["403", () => json(403, { error: "billing_forbidden", message: "denied" })],
    ["400", () => json(400, { error: "invalid_request", message: "Invalid question." })],
    ["502", () => json(502, { error: "upstream_unavailable", message: "unavailable" })],
    ["503", () => json(503, { error: "analytics_llm_unavailable", message: "unavailable" })],
    [
      "a network error",
      () => {
        throw new TypeError("Failed to fetch");
      },
    ],
  ])("still pins the kept result after a follow-up question fails with %s", async (_name, reply) => {
    open();
    ask();
    await screen.findByRole("button", { name: "Pin to Dashboard" });
    askReply = reply;
    ask("a follow-up question");
    await waitFor(() => expect(asks()).toHaveLength(2));
    await waitFor(() =>
      expect(
        screen.queryByTestId("fair-use-notice") ??
          screen.queryByTestId("unavailable-notice") ??
          screen.queryByRole("alert"),
      ).not.toBeNull(),
    );
    expect(screen.getByTestId("answer-text")).toHaveTextContent("45.2%");
    fireEvent.click(await screen.findByRole("button", { name: "Pin to Dashboard" }));
    fireEvent.click(await screen.findByRole("button", { name: "Pin widget" }));
    expect(await screen.findByText("Pinned to Board one.")).toBeInTheDocument();
    const pins = calls.filter((c) => c.path === "/api/dashboards/d1/widgets");
    expect(pins).toHaveLength(1);
    expect(pins[0].method).toBe("POST");
    expect(pins[0].body).toMatchObject({ recipe_id: "provider_sov_comparison", recipe_version: 1 });
  });

  it("does not let a viewer pin", async () => {
    open(false);
    ask();
    expect(await screen.findByText(/cannot be pinned/)).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Pin to Dashboard" })).toBeNull();
  });

  it("says when nothing matches and suggests recipes", async () => {
    askReply = () =>
      json(200, {
        status: "no_match",
        answer: "made up",
        widget: null,
        lineage: null,
        credits_charged: 0,
        fair_use: {},
        suggested_recipes: [{ recipe_id: RECIPE.recipe_id, title: RECIPE.title }],
      });
    open();
    ask("xyzzy unknown metric");
    expect(await screen.findByText("No governed analysis matches")).toBeInTheDocument();
    expect(screen.queryByText("made up")).toBeNull();
    expect(screen.getByRole("button", { name: RECIPE.title })).toBeInTheDocument();
  });

  it("waits out a 429 without retrying and keeps direct browsing working", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    open();
    ask();
    await screen.findByTestId("answer-text");
    askReply = () =>
      json(429, { error: "analytics_fair_use_limit_exceeded", message: "limit", retry_after_seconds: 45 }, { "Retry-After": "45" });
    ask("second question");
    expect(await screen.findByTestId("fair-use-notice")).toHaveTextContent("about 45 seconds");
    badge();
    expect(screen.getByLabelText("Your question")).toHaveValue("second question");
    expect(screen.getByTestId("answer-text")).toHaveTextContent("45.2%");
    expect(screen.getByRole("button", { name: "Ask" })).toBeDisabled();

    fireEvent.click(screen.getByRole("button", { name: "Browse governed recipes" }));
    fireEvent.click(await screen.findByRole("button", { name: /Share of voice by provider.*d/ }));
    fireEvent.click(await screen.findByRole("button", { name: "Run recipe" }));
    expect(await screen.findByTestId("widget-preview")).toBeInTheDocument();

    await act(async () => {
      await vi.advanceTimersByTimeAsync(46_000);
    });
    fireEvent.click(screen.getByRole("button", { name: "Ask a question" }));
    expect(screen.getByRole("button", { name: "Ask" })).toBeEnabled();
    expect(asks()).toHaveLength(2);
  });

  it("falls back to direct recipes on 503", async () => {
    askReply = () => json(503, { error: "analytics_llm_unavailable", message: "unavailable" });
    open();
    ask();
    expect(await screen.findByTestId("unavailable-notice")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Run a governed recipe" }));
    expect(await screen.findByRole("button", { name: /Share of voice by provider/ })).toBeInTheDocument();
  });

  it("shows a billing denial inline, keeping the question and previous results", async () => {
    open();
    ask();
    await screen.findByTestId("widget-preview");
    const previous = screen.getByTestId("answer-text").textContent;
    askReply = () =>
      json(403, { error: { code: "billing_forbidden", message: "internal: capability check failed" } });
    ask("how many run credits did we burn");
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "Billing analytics are only visible to owners, admins, and billing members.",
    );
    expect(screen.getByRole("alert")).not.toHaveTextContent("internal");
    expect(screen.getByLabelText("Your question")).toHaveValue("how many run credits did we burn");
    expect(screen.getByTestId("answer-text").textContent).toBe(previous);
    expect(screen.getAllByTestId("widget-preview")).toHaveLength(1);
  });

  it.each([
    "the answer needs data this operator is not permitted to read",
    "role operator is not permitted to perform billing_read",
  ])("shows billing copy for the API's denial: %s", async (detail) => {
    askReply = () => json(403, { error: "auth_forbidden", detail });
    open();
    ask("how much did we spend");
    expect(await screen.findByRole("alert")).toHaveTextContent("owners, admins, and billing members");
    expect(screen.getByRole("alert")).not.toHaveTextContent("billing_read");
  });

  it("does not call a billing member's write denial a billing denial", async () => {
    askReply = () =>
      json(403, { error: "auth_forbidden", detail: "role billing is not permitted to perform project_update" });
    open();
    ask();
    expect(await screen.findByRole("alert")).not.toHaveTextContent("owners, admins");
  });

  it("states a long fair-use wait in words", async () => {
    askReply = () => json(429, { error: "analytics_fair_use_limit_exceeded", retry_after_seconds: 5400 });
    open();
    ask();
    const notice = await screen.findByTestId("fair-use-notice");
    expect(notice).toHaveTextContent("You can ask again in 1 hour 30 minutes.");
    expect(notice).not.toHaveTextContent("5400");
  });

  it("renders no data when the first question is denied", async () => {
    askReply = () => json(403, { error: "billing_forbidden" });
    open();
    ask("billing forecast");
    expect(await screen.findByRole("alert")).toHaveTextContent("owners, admins, and billing members");
    expect(screen.queryByTestId("answer-text")).toBeNull();
    expect(screen.queryByTestId("recipe-panel")).toBeNull();
    expect(screen.queryByTestId("widget-preview")).toBeNull();
  });

  it("never renders secrets, SQL or markup from an answer or error", async () => {
    askReply = () => okAnswer("<img src=x> sk-abcdefghijklmnop SELECT * FROM prompt_runs");
    const { container } = open();
    ask();
    const text = await screen.findByTestId("answer-text");
    expect(text).toHaveTextContent("<img src=x>");
    expect(text.querySelector("img")).toBeNull();
    expect(container.textContent).not.toMatch(/sk-abcdef|SELECT|prompt_runs/);

    askReply = () => json(500, { error: "internal_error", message: "Bearer abcdefghijklmnop failed" });
    ask("again");
    await waitFor(() => expect(screen.getByRole("alert")).toHaveTextContent("[redacted]"));
    expect(container.textContent).not.toContain("abcdefghijklmnop");
  });
});
