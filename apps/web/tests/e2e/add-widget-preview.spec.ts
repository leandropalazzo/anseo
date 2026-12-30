// Story 69.7 — the Add panel drawer's preview, against the stateful mock.

import { expect, test } from "./fixtures";

test("previews a recipe, recovers from an error and writes nothing until added", async ({ page, request, axe }) => {
  const created = await request.post("/api/dashboards", {
    data: { name: `Preview ${Date.now().toString(36)}-${Math.floor(Math.random() * 1e6)}` },
  });
  expect(created.status()).toBe(201);
  const { id } = (await created.json()) as { id: string };

  let writes = 0;
  page.on("request", (r) => {
    if (r.method() === "POST" && r.url().endsWith(`/api/dashboards/${id}/widgets`)) writes += 1;
  });
  let fail = true;
  const windows: unknown[] = [];
  await page.route("**/api/analytics/recipes/*/run", async (route) => {
    windows.push(route.request().postDataJSON().parameters.window_days);
    if (!fail) return route.fallback();
    fail = false;
    await route.fulfill({ status: 500, json: { error: "internal_error", message: "preview broke" } });
  });

  await page.goto(`/app/dashboards/${id}`);
  await page.getByRole("button", { name: "Add widget" }).click();
  const dialog = page.getByTestId("add-widget-dialog");
  await dialog.getByRole("button", { name: /Share of voice by provider/ }).click();
  await dialog.getByRole("button", { name: "Retry preview" }).click();
  const body = dialog.getByTestId("add-widget-preview-body");
  await expect(body).toBeVisible();

  await dialog.getByLabel("Window (days)").fill("7");
  await expect.poll(() => windows.at(-1)).toBe(7);
  await expect(body).toBeVisible();
  await axe('[data-testid="add-widget-dialog"]');
  expect(writes).toBe(0);

  await dialog.getByRole("button", { name: "Add to dashboard" }).click();
  await expect(page.getByTestId("dash-item")).toHaveCount(1);
  expect(writes).toBe(1);
});
