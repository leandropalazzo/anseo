// Story 69.7 — the Share and export panel and the edit-layout additions.
// Runs against the stateful mock in mock-dashboards.mjs, like custom-dashboards.spec.ts.

import { readFile } from "node:fs/promises";
import type { APIRequestContext, Page } from "@playwright/test";

import { expect, test } from "./fixtures";

const unique = (label: string) => `${label} ${Date.now().toString(36)}-${Math.floor(Math.random() * 1e6)}`;

async function createDashboard(request: APIRequestContext, name: string) {
  const response = await request.post("/api/dashboards", {
    data: { name, template_id: "executive_overview" },
  });
  expect(response.status()).toBe(201);
  return (await response.json()) as { id: string };
}

async function downloaded(page: Page, button: string) {
  const event = page.waitForEvent("download");
  await page.getByTestId("share-export-panel").getByRole("button", { name: button }).click();
  const file = await event;
  return { name: file.suggestedFilename(), text: await readFile(await file.path(), "utf8") };
}

for (const theme of ["light", "dark"] as const) {
  test(`walks through Share and export in ${theme}`, async ({ page, request, context, axe }) => {
    const name = unique("Export");
    const { id } = await createDashboard(request, name);
    await context.grantPermissions(["clipboard-read", "clipboard-write"]);
    await page.addInitScript((t) => {
      window.localStorage.setItem("anseo-theme", t);
      // The real print dialog would block the run.
      window.print = () => {
        document.documentElement.dataset.printed = "yes";
      };
    }, theme);
    await page.goto("/app/dashboards");
    await page.getByRole("button", { name: `Share or export ${name}` }).click();

    const panel = page.getByRole("region", { name: "Share and export" });
    await expect(panel).toBeFocused();
    await expect(panel.getByRole("heading", { name })).toBeVisible();
    await expect(panel.getByText("Who can open it")).toBeVisible();
    await axe();

    await panel.getByRole("button", { name: "Copy link" }).click();
    await expect(panel.getByRole("status")).toHaveText("Link copied.");
    expect(await page.evaluate(() => navigator.clipboard.readText())).toContain(`/app/dashboards/${id}`);

    const csv = await downloaded(page, "CSV data");
    expect(csv.name).toMatch(/\.csv$/);
    expect(csv.text.split("\r\n")[0]).toBe("widget,status,as_of,row,field,value");
    expect(csv.text).toContain("Readiness Score,ok,");

    const definition = await downloaded(page, "Dashboard definition");
    expect(definition.name).toMatch(/\.json$/);
    expect(JSON.parse(definition.text).name).toBe(name);
    expect(JSON.parse(definition.text).widgets).toHaveLength(5);

    const opener = panel.getByRole("button", { name: "PDF report" });
    await opener.click();
    const report = page.getByRole("dialog", { name: "PDF report" });
    await expect(report.getByRole("heading", { level: 1, name })).toBeVisible();
    await expect(report.getByRole("region", { name: "Readiness Score" })).toBeVisible();
    await expect(page.locator("html")).toHaveAttribute("data-printed", "yes");
    await axe();

    // On paper only the report remains, without its buttons.
    await page.emulateMedia({ media: "print" });
    await expect(panel).toBeHidden();
    await expect(report.getByRole("button", { name: "Close report" })).toBeHidden();
    await expect(report.getByRole("heading", { level: 1, name })).toBeVisible();
    await page.emulateMedia({ media: "screen" });

    await report.getByRole("button", { name: "Close report" }).click();
    await expect(report).toHaveCount(0);
    await expect(opener).toBeFocused();
  });

  test(`edit layout shows its banner, sizes and add tile without clipping in ${theme}`, async ({ page, request, axe }) => {
    const { id } = await createDashboard(request, unique("Edit"));
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.addInitScript((t) => window.localStorage.setItem("anseo-theme", t), theme);
    await page.goto(`/app/dashboards/${id}`);
    await expect(page.getByTestId("dash-item")).toHaveCount(5);
    await expect(page.getByTestId("lineage-badge")).toHaveCount(5);
    await page.getByRole("button", { name: "Edit layout" }).click();

    await expect(page.getByTestId("edit-mode-banner")).toContainText("Panels snap to a 12-column grid.");
    await expect(page.getByTestId("widget-size")).toHaveText(Array(5).fill(/^\d+ of 12$/));

    // KPI cards are two rows tall, the tightest fit on the grid.
    const cards = page.locator('[data-testid="dash-item"][data-h="2"]').getByTestId("widget-content");
    await expect(cards).toHaveCount(3);
    for (const content of await cards.all()) {
      expect(await content.evaluate((node) => node.scrollHeight - node.clientHeight)).toBeLessThanOrEqual(0);
    }
    await axe();

    await page.getByTestId("add-panel-tile").click();
    await expect(page.getByTestId("add-widget-dialog")).toBeVisible();
  });
}

test("the dashboard screens do not overflow at 375px with the larger headings", async ({ page, request }) => {
  const { id } = await createDashboard(request, unique("Narrow Multi-LLM Share of Voice"));
  await page.setViewportSize({ width: 375, height: 900 });
  const overflow = () =>
    page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);

  await page.goto("/app/dashboards");
  await expect(page.getByTestId("share-export-panel")).toBeVisible();
  expect(await overflow()).toBeLessThanOrEqual(0);
  await page.goto(`/app/dashboards/${id}`);
  await expect(page.getByTestId("dash-item")).toHaveCount(5);
  await page.getByRole("button", { name: "Edit layout" }).click();
  expect(await overflow()).toBeLessThanOrEqual(0);
  await page.getByRole("button", { name: "Add widget" }).click();
  await expect(page.getByTestId("add-widget-dialog")).toBeVisible();
  expect(await overflow()).toBeLessThanOrEqual(0);
});
