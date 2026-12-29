import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { AddWidgetDialog } from "@/components/dashboards/add-widget-dialog";
import { RECIPE } from "./dashboard-fixtures";

let added: Array<{ widget_type: string }> = [];

beforeEach(() => {
  added = [];
  vi.stubGlobal("fetch", async (path: string, init: RequestInit = {}) => {
    const body =
      init.method === "POST"
        ? (added.push(JSON.parse(String(init.body))), { id: "w1" })
        : path.startsWith("/api/analytics/recipes/")
          ? RECIPE
          : { catalog_version: "1.0.0", recipes: [{ recipe_id: RECIPE.recipe_id, version: 1, title: RECIPE.title, description: "d", matched_topics: [] }] };
    return new Response(JSON.stringify(body), { status: 200 });
  });
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

async function add(pick?: RegExp) {
  render(<AddWidgetDialog open dashboardId="d1" onClose={() => {}} onAdded={() => {}} />);
  if (pick) fireEvent.click(screen.getByRole("radio", { name: pick }));
  fireEvent.click(await screen.findByRole("button", { name: /Share of voice by provider/ }));
  fireEvent.click(await screen.findByRole("button", { name: "Add to dashboard" }));
  await waitFor(() => expect(added).toHaveLength(1));
  return added[0].widget_type;
}

describe("AddWidgetDialog", () => {
  it("keeps a widget type the user picked before choosing a recipe", async () => {
    expect(await add(/KPI stat/)).toBe("kpi");
  });

  it("defaults to the recipe's type when none was picked", async () => {
    expect(await add()).toBe("provider_bar");
  });

  it("stores only the recipe binding, parameters and presentation", async () => {
    await add();
    expect(added[0]).toEqual({
      recipe_id: RECIPE.recipe_id,
      recipe_version: RECIPE.version,
      widget_type: "provider_bar",
      title: RECIPE.title,
      params: { window_days: 30 },
      w: 6,
      h: 4,
    });
  });
});
