// Story 69.7 — spacing on the two dashboard pages, measured in the browser
// against the design boards' values: the page padding, the Share and export
// panel's bottom space, "+ New dashboard", and the edit-mode panel.

import type { APIRequestContext, Page } from "@playwright/test";

import { expect, test } from "./fixtures";

const unique = (label: string) => `${label} ${Date.now().toString(36)}-${Math.floor(Math.random() * 1e6)}`;

async function createDashboard(request: APIRequestContext) {
  const response = await request.post("/api/dashboards", {
    data: { name: unique("Board spacing"), template_id: "executive_overview" },
  });
  expect(response.status()).toBe(201);
  return (await response.json()) as { id: string };
}

/** Space between the edge of <main> and the page content, on each side. */
function pagePadding(page: Page, rootTestId: string) {
  return page.evaluate((id) => {
    const main = document.querySelector('[data-testid="app-main"]')!.getBoundingClientRect();
    const root = document.querySelector(`[data-testid="${id}"]`)!;
    const box = root.getBoundingClientRect();
    const style = getComputedStyle(root);
    return {
      top: box.top + Number.parseFloat(style.paddingTop) - main.top,
      left: box.left + Number.parseFloat(style.paddingLeft) - main.left,
      right: main.right - (box.right - Number.parseFloat(style.paddingRight)),
      scrollWidth: document.documentElement.scrollWidth,
      innerWidth: window.innerWidth,
    };
  }, rootTestId);
}

const near = (actual: number, expected: number, what: string) =>
  expect(Math.abs(actual - expected), `${what}: expected ${expected}, measured ${actual}`).toBeLessThanOrEqual(0.5);

// `.main{padding:40px 48px}`, and `24px 16px` up to 900 px wide.
const PADDING = [
  { width: 1440, top: 40, side: 48 },
  { width: 375, top: 24, side: 16 },
] as const;

for (const { width, top, side } of PADDING) {
  test(`gives the dashboard pages the board's page padding at ${width} px`, async ({ page, request }) => {
    const { id } = await createDashboard(request);
    await page.setViewportSize({ width, height: 900 });

    await page.goto("/app/dashboards");
    await expect(page.getByTestId("dashboard-card").first()).toBeVisible();
    const library = await pagePadding(page, "dashboards-page");
    near(library.top, top, "library top");
    near(library.left, side, "library left");
    near(library.right, side, "library right");
    expect(library.scrollWidth, "library: no horizontal page overflow").toBeLessThanOrEqual(library.innerWidth);

    await page.goto(`/app/dashboards/${id}`);
    await expect(page.getByTestId("widget-card").first()).toBeVisible();
    const view = await pagePadding(page, "dashboard-workspace");
    near(view.top, top, "view top");
    near(view.left, side, "view left");
    near(view.right, side, "view right");
    expect(view.scrollWidth, "view: no horizontal page overflow").toBeLessThanOrEqual(view.innerWidth);
  });
}

test("leaves the shared shell's padding as it is on other pages", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto("/runs");
  await expect(page.getByTestId("runs-table")).toBeVisible();
  const padding = await page.getByTestId("app-main").evaluate((main) => getComputedStyle(main).padding);
  expect(padding).toBe("20px 20px 60px");
});

/** Space under the panel's two columns, inside its 1 px border. */
async function spaceUnderColumns(page: Page) {
  return page.getByTestId("share-export-panel").evaluate((panel) => {
    const columns = panel.children[2].getBoundingClientRect();
    return panel.getBoundingClientRect().bottom - 1 - columns.bottom;
  });
}

test("leaves the panel's 20 px under Copy link while the status line is empty", async ({ page, request }) => {
  const { id } = await createDashboard(request);
  await page.setViewportSize({ width: 1440, height: 900 });

  // In the library.
  await page.goto("/app/dashboards");
  const panel = page.getByTestId("share-export-panel");
  await expect(panel).toBeVisible();
  await expect(panel.getByRole("status")).toBeEmpty();
  near(await spaceUnderColumns(page), 20, "library: space under the columns");

  // In view mode.
  await page.goto(`/app/dashboards/${id}`);
  await page.getByRole("button", { name: "Share or export" }).click();
  await expect(panel).toBeVisible();
  near(await spaceUnderColumns(page), 20, "view mode: space under the columns");

  // A notice still shows, on the same live region, below the columns.
  await page.evaluate(() => {
    Object.defineProperty(navigator, "clipboard", { value: { writeText: async () => {} }, configurable: true });
  });
  await panel.getByRole("button", { name: "Copy link" }).click();
  await expect(panel.getByRole("status")).toHaveText("Link copied.");
  await expect(panel.getByRole("status")).toBeVisible();
});

test("keeps the plus and the label of '+ New dashboard' a word space apart", async ({ page, request }) => {
  await createDashboard(request);
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto("/app/dashboards");
  const button = page.getByRole("button", { name: "New dashboard" });
  await expect(button).toBeVisible();
  const gap = await button.evaluate((el) => {
    const label = el.querySelector('[data-testid="new-dashboard-label"]')!;
    const range = document.createRange();
    const plus = label.firstElementChild!.firstChild!;
    range.setStart(plus, 0);
    range.setEnd(plus, 1);
    const plusRight = range.getBoundingClientRect().right;
    const word = label.lastChild!;
    range.setStart(word, 0);
    range.setEnd(word, 1);
    return range.getBoundingClientRect().left - plusRight;
  });
  // A word space at 14 px is a few pixels; the button's flex gap was 8 px.
  expect(gap).toBeGreaterThan(1);
  expect(gap).toBeLessThan(6);
});

test("lines the edit-mode panel up: 14 px sides, 12 px under the title row, tile one grid gap below", async ({ page, request }) => {
  const { id } = await createDashboard(request);
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto(`/app/dashboards/${id}`);
  await expect(page.getByTestId("widget-card").first()).toBeVisible();
  await expect(page.getByText("Loading widget…")).toHaveCount(0);
  await page.getByRole("button", { name: "Edit layout" }).click();
  await expect(page.getByTestId("edit-mode-banner")).toBeVisible();

  const cards = await page.getByTestId("widget-card").evaluateAll((nodes) =>
    nodes.map((card) => {
      const box = card.getBoundingClientRect();
      const header = card.querySelector("header")!;
      const title = card.querySelector("h2")!;
      const content = card.querySelector('[data-testid="widget-content"]')!;
      const lineage = card.querySelector('[data-testid="widget-footer"] summary')!;
      return {
        title: title.textContent,
        kpi: Boolean(card.querySelector('[data-testid="kpi-value"]')),
        titleLeft: title.getBoundingClientRect().left - box.left,
        lineageLeft: lineage.getBoundingClientRect().left - box.left,
        titleRowToBody: content.getBoundingClientRect().top + Number.parseFloat(getComputedStyle(content).paddingTop) - header.getBoundingClientRect().bottom,
        overflow: content.scrollHeight - content.clientHeight,
      };
    }),
  );
  expect(cards.length).toBeGreaterThan(3);
  for (const card of cards) {
    // 1 px border plus the 14 px padding.
    near(card.titleLeft, 15, `${card.title}: title inset`);
    near(card.lineageLeft, 15, `${card.title}: lineage inset`);
    near(card.titleRowToBody, card.kpi ? 4 : 12, `${card.title}: title row to body`);
    expect(card.overflow, `${card.title}: body fits its saved height`).toBeLessThanOrEqual(1);
  }

  const gap = await page.evaluate(() => {
    const grid = document.querySelector('[data-testid="dashboard-grid"]')!.getBoundingClientRect();
    const tile = document.querySelector('[data-testid="add-panel-tile"]')!.getBoundingClientRect();
    return tile.top - grid.bottom;
  });
  near(gap, 20, "panel grid to add tile");
});
