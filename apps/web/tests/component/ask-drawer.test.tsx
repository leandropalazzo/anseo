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
    expect(notice).toHaveTextContent("about 2 hours");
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
