import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { AddWidgetDialog } from "@/components/dashboards/add-widget-dialog";
import { makeSpec, RECIPE } from "./dashboard-fixtures";

let runs: Array<{ window_days?: number }> = [];
let writes: string[] = [];
let failures = 0;

const json = (status: number, body: unknown) => new Response(JSON.stringify(body), { status });

beforeEach(() => {
  runs = [];
  writes = [];
  failures = 0;
  vi.stubGlobal("fetch", async (path: string, init: RequestInit = {}) => {
    if (path.endsWith("/run")) {
      runs.push(JSON.parse(String(init.body)).parameters);
      if (failures > 0) {
        failures -= 1;
        return json(500, { error: "internal_error", message: "preview broke" });
      }
      return json(200, makeSpec());
    }
    if (init.method === "POST") {
      writes.push(path);
      return json(200, { id: "w1" });
    }
    if (path.startsWith("/api/analytics/recipes/")) return json(200, RECIPE);
    return json(200, {
      catalog_version: "1.0.0",
      recipes: [{ recipe_id: RECIPE.recipe_id, version: 1, title: RECIPE.title, description: "d", matched_topics: [] }],
    });
  });
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

async function chooseRecipe() {
  render(<AddWidgetDialog open dashboardId="d1" onClose={() => {}} onAdded={() => {}} />);
  fireEvent.click(await screen.findByRole("button", { name: /Share of voice by provider/ }));
}

describe("AddWidgetDialog preview", () => {
  it("shows empty query builder and preview steps before a recipe is chosen", () => {
    render(<AddWidgetDialog open dashboardId="d1" onClose={() => {}} onAdded={() => {}} />);
    expect(screen.getByText("2 · Query builder")).toBeInTheDocument();
    expect(screen.getByText("The preview appears once you choose a recipe.")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Add to dashboard" })).toBeNull();
  });

  it("renders the preview without adding a widget until asked", async () => {
    await chooseRecipe();
    expect(await screen.findByTestId("add-widget-preview-body")).toBeInTheDocument();
    expect(writes).toEqual([]);
    fireEvent.click(screen.getByRole("button", { name: "Add to dashboard" }));
    await waitFor(() => expect(writes).toEqual(["/api/dashboards/d1/widgets"]));
  });

  it("offers Retry preview after an error, and the retry works", async () => {
    failures = 1;
    await chooseRecipe();
    fireEvent.click(await screen.findByRole("button", { name: "Retry preview" }));
    expect(await screen.findByTestId("add-widget-preview-body")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Retry preview" })).toBeNull();
    expect(runs).toHaveLength(2);
    expect(writes).toEqual([]);
  });

  it("refreshes the preview when a parameter changes", async () => {
    await chooseRecipe();
    await screen.findByTestId("add-widget-preview-body");
    fireEvent.change(screen.getByLabelText("Window (days)"), { target: { value: "7" } });
    await waitFor(() => expect(runs.at(-1)?.window_days).toBe(7));
    expect(await screen.findByTestId("add-widget-preview-body")).toBeInTheDocument();
    expect(writes).toEqual([]);
  });
});
