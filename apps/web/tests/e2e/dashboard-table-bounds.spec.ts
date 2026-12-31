// Story 69.7 — where the data table's edges fall, measured in the browser.
// On a dashboard card and in the Add panel preview the table runs to the panel
// edges. In the Ask drawer it stays inside the recipe card.

import type { APIRequestContext, Locator } from "@playwright/test";

import { expect, test } from "./fixtures";

const unique = (label: string) => `${label} ${Date.now().toString(36)}-${Math.floor(Math.random() * 1e6)}`;

async function createDashboard(request: APIRequestContext, template_id?: string) {
  const response = await request.post("/api/dashboards", {
    data: { name: unique("Table bounds"), ...(template_id ? { template_id } : {}) },
  });
  expect(response.status()).toBe(201);
  return (await response.json()) as { id: string };
}

async function edges(locator: Locator) {
  const box = await locator.boundingBox();
  if (!box) throw new Error("element has no box");
  return { left: box.x, right: box.x + box.width };
}

const TABLE = { name: /scrollable table$/ };

for (const theme of ["light", "dark"] as const) {
  test(`keeps a table inside the Ask drawer's recipe card in ${theme}`, async ({ page, request, axe }) => {
    const { id } = await createDashboard(request);
    await page.addInitScript((t) => window.localStorage.setItem("anseo-theme", t), theme);
    await page.goto(`/app/dashboards/${id}`);
    await page.getByRole("button", { name: "Ask Citation Intelligence" }).click();
    const drawer = page.getByTestId("ask-drawer");
    await drawer.getByRole("button", { name: "Browse governed recipes" }).click();
    const panel = drawer.getByTestId("recipe-panel");

    // A table result.
    await drawer.getByRole("button", { name: /Citation source domain gaps/ }).click();
    await drawer.getByRole("button", { name: "Run recipe" }).click();
    const table = panel.getByRole("region", TABLE);
    await expect(table).toBeVisible();
    const card = await edges(panel);
    const result = await edges(table);
    // Inside the card's 1 px border and 10 px padding on both sides.
    expect(result.left).toBeGreaterThanOrEqual(card.left + 10);
    expect(result.right).toBeLessThanOrEqual(card.right - 10);
    await axe('[data-testid="ask-drawer"]');

    // An opened "Show data table" section under a chart.
    await drawer.getByRole("button", { name: /Share of voice by provider/ }).click();
    await drawer.getByRole("button", { name: "Run recipe" }).click();
    await panel.getByText("Show data table").click();
    const disclosed = await edges(panel.getByRole("region", TABLE));
    const cardAgain = await edges(panel);
    expect(disclosed.left).toBeGreaterThanOrEqual(cardAgain.left + 10);
    expect(disclosed.right).toBeLessThanOrEqual(cardAgain.right - 10);
  });
}

test("runs a table to the edges of a dashboard card, in view and edit mode", async ({ page, request }) => {
  const { id } = await createDashboard(request, "agency_client_report");
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto(`/app/dashboards/${id}`);
  const widget = page.getByTestId("widget-card").filter({ has: page.getByRole("heading", { name: "Citation Source Gaps" }) });
  const table = widget.getByTestId("widget-content").getByRole("region", TABLE);
  await expect(table).toBeVisible();

  for (const mode of ["view", "edit"] as const) {
    if (mode === "edit") await page.getByRole("button", { name: "Edit layout" }).click();
    const card = await edges(widget);
    const result = await edges(table);
    // Flush with the inside of the card's 1 px border.
    expect(Math.abs(result.left - (card.left + 1)), `${mode}: left edge`).toBeLessThanOrEqual(0.5);
    expect(Math.abs(result.right - (card.right - 1)), `${mode}: right edge`).toBeLessThanOrEqual(0.5);
  }
});

test("runs a table to the edges of the Add panel preview card", async ({ page, request }) => {
  const { id } = await createDashboard(request);
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto(`/app/dashboards/${id}`);
  await page.getByRole("button", { name: "Add widget" }).click();
  const dialog = page.getByTestId("add-widget-dialog");
  await dialog.getByRole("button", { name: /Citation source domain gaps/ }).click();
  const body = dialog.getByTestId("add-widget-preview-body");
  const table = body.getByRole("region", TABLE);
  await expect(table).toBeVisible();
  const card = await edges(body.locator(".."));
  const result = await edges(table);
  expect(Math.abs(result.left - (card.left + 1))).toBeLessThanOrEqual(0.5);
  expect(Math.abs(result.right - (card.right - 1))).toBeLessThanOrEqual(0.5);
});
