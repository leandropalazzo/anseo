// Story 69.3 — Citation Intelligence custom dashboards and the pin flow.
// Runs against the stateful mock in mock-dashboards.mjs. The mock is shared by
// parallel workers, so every test creates its own uniquely named dashboards.

import type { APIRequestContext, Locator, Page } from "@playwright/test";

import { expect, test } from "./fixtures";
import { MOCK_API_ORIGIN } from "./ports";

const unique = (label: string) => `${label} ${Date.now().toString(36)}-${Math.floor(Math.random() * 1e6)}`;

const LEAKS = [/\bsk-[A-Za-z0-9_-]{8,}/, /\bBearer\s+[A-Za-z0-9._-]{8,}/, /\bSELECT\b[\s\S]*\bFROM\b/, /e2e-test-key/];

async function createDashboard(request: APIRequestContext, body: { name: string; template_id?: string }) {
  const response = await request.post("/api/dashboards", { data: body });
  expect(response.status()).toBe(201);
  return (await response.json()) as { id: string };
}

const card = (page: Page, name: string) =>
  page.getByTestId("dashboard-card").filter({ has: page.getByRole("link", { name, exact: true }) });

const items = (page: Page) => page.getByTestId("dash-item");

const openMoveControl = (page: Page, title: string) =>
  page.getByRole("button", { name: `Move or resize ${title}`, exact: true }).click();

/** Rewrite what the BFF returns, to simulate a caller the mock cannot name. */
async function rewriteList(page: Page, change: (body: Record<string, unknown>) => unknown) {
  await page.route("**/api/dashboards", async (route) => {
    if (route.request().method() !== "GET") return route.fallback();
    const response = await route.fetch();
    await route.fulfill({ response, json: change(await response.json()) });
  });
}

const LIBRARY_WRITES = /New dashboard|Use template|Edit |Share |Delete |Pin |Duplicate /;

/** Drag an element straight down by an exact number of pixels. */
async function dragDown(page: Page, target: Locator, pixels: number) {
  await target.scrollIntoViewIfNeeded();
  const box = (await target.boundingBox())!;
  const [x, y] = [box.x + box.width / 2, box.y + box.height / 2];
  const saved = page.waitForResponse((r) => r.url().endsWith("/layout") && r.ok());
  await page.mouse.move(x, y);
  await page.mouse.down();
  await page.mouse.move(x, y + pixels, { steps: 8 });
  await page.mouse.up();
  await saved;
}

async function positions(page: Page) {
  return items(page).evaluateAll((nodes) =>
    nodes.map((n) => {
      const d = (n as HTMLElement).dataset;
      return `${d.widgetId}:${d.x},${d.y},${d.w},${d.h}`;
    }),
  );
}

test.describe("AC1 library, templates and sharing", () => {
  test("creates all four templates", async ({ page }) => {
    const templates = [
      ["Executive Overview", 5],
      ["Multi-LLM Share of Voice", 3],
      ["Technical Readiness & Apex Parity", 3],
      ["Agency Client Report", 4],
    ] as const;
    for (const [name, count] of templates) {
      await page.goto("/app/dashboards");
      await page.getByRole("button", { name: `Use template ${name}` }).click();
      await page.waitForURL(/\/app\/dashboards\/[0-9a-f-]{36}$/);
      await expect(items(page)).toHaveCount(count);
    }
  });

  test("lists pinned first, duplicates, unpins and deletes with confirmation", async ({ page, request }) => {
    const first = unique("Alpha");
    const second = unique("Recent");
    await createDashboard(request, { name: first });
    await createDashboard(request, { name: second });
    await page.goto("/app/dashboards");

    await page.getByRole("button", { name: `Pin ${first}` }).click();
    await expect(card(page, first)).toContainText("Pinned ·");
    const names = await page.getByTestId("dashboard-card").locator("h3").allTextContents();
    expect(names.indexOf(first)).toBeLessThan(names.indexOf(second));
    await page.getByRole("button", { name: `Unpin ${first}` }).click();
    await expect(card(page, first)).not.toContainText("Pinned ·");

    await page.getByRole("button", { name: `Duplicate ${first}` }).click();
    await expect(card(page, `${first} (copy)`)).toBeVisible();

    await page.getByLabel("Search dashboards").fill(second);
    await expect(page.getByTestId("dashboard-card")).toHaveCount(1);
    await page.getByRole("button", { name: `Delete ${second}` }).click();
    await page.getByTestId("delete-dialog").getByRole("button", { name: "Delete dashboard" }).click();
    await expect(card(page, second)).toHaveCount(0);
  });

  test("shares a read-only view and reports a revoked link honestly", async ({ page, request }) => {
    const name = unique("Shared");
    await createDashboard(request, { name, template_id: "executive_overview" });
    await page.goto("/app/dashboards");
    await page.getByRole("button", { name: `Share ${name}` }).click();
    const dialog = page.getByTestId("share-dialog");
    await dialog.getByRole("button", { name: "Create share link" }).click();
    const url = await dialog.getByTestId("share-url").inputValue();
    expect(url).toMatch(/\/shared\/dashboards\/[A-Za-z0-9_-]{43}$/);

    const reader = await page.context().newPage();
    await reader.goto(url);
    await expect(reader.getByRole("heading", { level: 1, name })).toBeVisible();
    await expect(items(reader)).toHaveCount(5);
    await expect(reader.getByTestId("app-sidebar")).toHaveCount(0);
    await expect(reader.getByRole("button", { name: /Edit|Share|Pin|Add widget|Remove/ })).toHaveCount(0);
    const anonymous = await page.context().browser()!.newContext({ baseURL: new URL(url).origin });
    const visit = await anonymous.request.get(new URL(url).pathname);
    expect(visit.headers()["set-cookie"] ?? "").not.toContain("anseo_project");
    const shared = await anonymous.request.get(new URL(url).pathname.replace("/shared/", "/api/shared/"));
    expect(shared.status()).toBe(200);
    expect(shared.headers()["cache-control"]).toContain("no-store");
    await anonymous.close();

    await dialog.getByRole("button", { name: "Revoke" }).click();
    await expect(dialog.getByTestId("share-link")).toContainText("Revoked");
    await reader.reload();
    await expect(reader.getByTestId("shared-not-found")).toBeVisible();
  });
});

test.describe("AC2 layout editing", () => {
  test("keyboard, drag and resize persist across reload", async ({ page, request }) => {
    const { id } = await createDashboard(request, { name: unique("Layout"), template_id: "executive_overview" });
    // Tall enough that pointer drags never leave the viewport.
    await page.setViewportSize({ width: 1280, height: 1400 });
    await page.goto(`/app/dashboards/${id}`);
    await expect(items(page)).toHaveCount(5);
    await page.getByRole("button", { name: "Edit layout" }).click();

    const saved = () => page.waitForResponse((r) => r.url().endsWith("/layout") && r.ok());
    let done = saved();
    await openMoveControl(page, "Citation Trend");
    await page.getByRole("button", { name: "Narrower: Citation Trend" }).click();
    await done;
    await expect(page.getByTestId("layout-announcer")).toContainText("7 wide");

    done = saved();
    await page.getByRole("button", { name: "Move down: Citation Trend" }).click();
    await done;

    const trend = items(page).filter({ has: page.getByRole("region", { name: "Citation Trend" }) });
    const resize = trend.getByTestId("resize-handle");
    await resize.scrollIntoViewIfNeeded();
    const box = (await resize.boundingBox())!;
    done = saved();
    await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
    await page.mouse.down();
    await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2 + 110, { steps: 5 });
    await page.mouse.up();
    await done;
    await expect(trend).toHaveAttribute("data-h", "5");

    const handle = trend.getByTestId("drag-handle");
    await handle.scrollIntoViewIfNeeded();
    const grip = (await handle.boundingBox())!;
    done = saved();
    await page.mouse.move(grip.x + grip.width / 2, grip.y + grip.height / 2);
    await page.mouse.down();
    await page.mouse.move(grip.x + grip.width / 2, grip.y + grip.height / 2 + 210, { steps: 8 });
    await page.mouse.up();
    await done;

    const before = await positions(page);
    await page.reload();
    await expect(items(page)).toHaveCount(5);
    expect(await positions(page)).toEqual(before);
  });

  test("renames a dashboard and edits its description", async ({ page, request }) => {
    const name = unique("Rename");
    await createDashboard(request, { name });
    await page.goto("/app/dashboards");
    await page.getByRole("button", { name: `Edit ${name}` }).click();
    const dialog = page.getByTestId("edit-dialog");
    await dialog.getByLabel("Name").fill(`${name} renamed`);
    await dialog.getByLabel("Description (optional)").fill("Weekly review");
    await dialog.getByRole("button", { name: "Save changes" }).click();
    await expect(card(page, `${name} renamed`)).toContainText("Weekly review");
    await page.reload();
    await expect(card(page, `${name} renamed`)).toContainText("Weekly review");
  });

  test("pointer drag and resize follow the row pitch", async ({ page, request }) => {
    const { id } = await createDashboard(request, { name: unique("Pitch") });
    const added = await request.post(`/api/dashboards/${id}/widgets`, {
      data: { recipe_id: "provider_sov_comparison", recipe_version: 1, widget_type: "kpi", title: "Pitched", params: {}, x: 0, y: 0, w: 6, h: 4 },
    });
    expect(added.status()).toBe(201);
    await page.setViewportSize({ width: 1280, height: 1400 });
    await page.goto(`/app/dashboards/${id}`);
    await page.getByRole("button", { name: "Edit layout" }).click();
    const item = items(page).first();

    // Rows are 88px with a 16px gap.
    await dragDown(page, item.getByTestId("resize-handle"), 2 * 104);
    await expect(item).toHaveAttribute("data-h", "6");
    await dragDown(page, item.getByTestId("drag-handle"), 3 * 104);
    await expect(item).toHaveAttribute("data-y", "3");
  });

  test("hides the drag handle below 768px and keeps the move menu", async ({ page, request }) => {
    const { id } = await createDashboard(request, { name: unique("Narrow"), template_id: "executive_overview" });
    await page.setViewportSize({ width: 375, height: 900 });
    await page.goto(`/app/dashboards/${id}`);
    await page.getByRole("button", { name: "Edit layout" }).click();
    await expect(page.getByTestId("drag-handle").first()).toBeHidden();

    const titles = () => page.getByTestId("widget-card").evaluateAll((n) => n.map((e) => e.getAttribute("aria-label")));
    const [first, second] = await titles();
    const toggle = page.getByRole("button", { name: `Move or resize ${first}`, exact: true });
    await toggle.press("Enter");
    await page.getByRole("button", { name: `Move down: ${first}` }).press("Enter");
    await expect.poll(async () => (await titles()).slice(0, 2)).toEqual([second, first]);
    await expect(page.getByRole("button", { name: `Move down: ${first}` })).toBeFocused();
    await page.keyboard.press("Escape");
    await expect(toggle).toBeFocused();
  });

  test("rolls back a failed layout save", async ({ page, request }) => {
    const { id } = await createDashboard(request, {
      name: unique("__fail_layout__"),
      template_id: "executive_overview",
    });
    await page.goto(`/app/dashboards/${id}`);
    await expect(items(page)).toHaveCount(5);
    const before = await positions(page);
    await page.getByRole("button", { name: "Edit layout" }).click();
    await openMoveControl(page, "Citation Trend");
    await page.getByRole("button", { name: "Move down: Citation Trend" }).click();
    await expect(page.getByTestId("toast")).toContainText("has been restored");
    expect(await positions(page)).toEqual(before);
  });

  test("adds a widget from the library and shows unavailable sources", async ({ page, request }) => {
    const { id } = await createDashboard(request, { name: unique("Library"), template_id: "multi_llm_sov" });
    await page.goto(`/app/dashboards/${id}`);
    await expect(page.getByText("Source unavailable")).toBeVisible();

    await page.getByRole("button", { name: "Add widget" }).click();
    const dialog = page.getByTestId("add-widget-dialog");
    await expect(dialog.getByRole("radio")).toHaveCount(6);
    await dialog.getByRole("button", { name: /Claim fact-check gaps/ }).click();
    await dialog.getByLabel("Widget title").fill("Claims to fix");
    await dialog.getByRole("button", { name: "Add to dashboard" }).click();
    await expect(page.getByRole("region", { name: "Claims to fix" })).toContainText("no free tier");
    const stored = await (await request.get("/api/dashboards/" + id)).json();
    const added = stored.widgets.find((w: { title: string }) => w.title === "Claims to fix");
    expect(added.options).toEqual({});
  });
});

test.describe("AC3 global filters", () => {
  test("applies filters, saves the preset and survives reload", async ({ page, request }) => {
    const { id } = await createDashboard(request, { name: unique("Filters"), template_id: "executive_overview" });
    await page.goto(`/app/dashboards/${id}`);
    const sov = page.getByRole("region", { name: "Share of Voice", exact: true });
    await expect(sov.getByTestId("kpi-value")).toHaveText("45.2%");
    await expect(sov.getByTestId("delta-badge")).toContainText("+2.5 pts");

    const filters = page.getByRole("region", { name: "Global filters" });
    await filters.getByRole("button", { name: "7d" }).click();
    await expect(sov.getByTestId("kpi-value")).toHaveText("61.5%");
    await filters.getByRole("button", { name: "Anthropic" }).click();
    await filters.getByLabel("Domain").fill("example.com");
    await filters.getByRole("button", { name: "Apply domain" }).click();
    await expect(filters.getByLabel("Compare").locator("option")).toHaveText(["Previous period", "No comparison"]);
    await filters.getByLabel("Compare").selectOption("none");
    await expect(sov.getByTestId("kpi-value")).toHaveText("61.5%");
    await expect(sov.getByTestId("delta-badge")).toHaveCount(0);

    await filters.getByRole("button", { name: "Save preset" }).click();
    await expect(filters.getByRole("button", { name: "Save preset" })).toBeDisabled();
    await page.reload();
    await expect(sov.getByTestId("kpi-value")).toHaveText("61.5%");
    await expect(filters.getByRole("button", { name: "7d" })).toHaveAttribute("aria-pressed", "true");
    await expect(filters.getByRole("button", { name: "Anthropic" })).toHaveAttribute("aria-pressed", "true");
    await expect(filters.getByLabel("Domain")).toHaveValue("example.com");
    await expect(filters.getByLabel("Compare")).toHaveValue("none");
    await filters.getByLabel("Compare").selectOption("previous_period");
    await expect(sov.getByTestId("delta-badge")).toBeVisible();
    await filters.getByLabel("Compare").selectOption("none");
    await expect(sov.getByTestId("delta-badge")).toHaveCount(0);

    await filters.getByRole("button", { name: "Custom" }).click();
    await filters.getByLabel("Start date").fill("2026-05-01");
    await filters.getByLabel("End date").fill("2026-05-10");
    await filters.getByRole("button", { name: "Apply range" }).click();
    await expect(filters.getByRole("button", { name: "Save preset" })).toBeEnabled();

    await filters.getByLabel("Domain").fill("not a domain");
    await filters.getByRole("button", { name: "Apply domain" }).click();
    await filters.getByRole("button", { name: "Save preset" }).click();
    await expect(filters.getByRole("alert")).toContainText("domain must be");
  });
});

test.describe("AC4 and AC7 Ask Citation Intelligence", () => {
  test("asks, shows lineage and pins to another dashboard", async ({ page, request }) => {
    const source = await createDashboard(request, { name: unique("Source") });
    const targetName = unique("Target");
    const target = await createDashboard(request, { name: targetName });

    const bodies: Promise<string>[] = [];
    const logs: string[] = [];
    page.on("console", (message) => logs.push(message.text()));
    page.on("response", (response) => {
      if (new URL(response.url()).pathname.startsWith("/api/")) {
        bodies.push(response.text().catch(() => ""));
      }
    });

    await page.goto(`/app/dashboards/${source.id}`);
    await page.getByRole("button", { name: "Ask Citation Intelligence" }).click();
    const drawer = page.getByTestId("ask-drawer");
    await expect(drawer.getByTestId("credit-badge")).toHaveText("0 Run Credits (included fair-use)");
    await drawer.getByLabel("Your question").fill("compare my share of voice across providers");
    await drawer.getByRole("button", { name: "Ask", exact: true }).click();
    await expect(drawer.getByTestId("answer-text")).toContainText("share of voice");
    await expect(drawer.getByTestId("credit-badge")).toBeVisible();
    await expect(drawer.getByTestId("recipe-panel").getByTestId("lineage-badge")).toContainText(
      "provider_sov_comparison v1",
    );

    await drawer.getByRole("button", { name: "Pin to Dashboard" }).click();
    await drawer.getByLabel("Dashboard", { exact: true }).selectOption(target.id);
    await drawer.getByLabel("Widget title").fill("Pinned answer");
    await drawer.getByRole("button", { name: "Pin widget" }).click();
    await expect(drawer.getByText(`Pinned to ${targetName}.`)).toBeVisible();
    const pinned = await (await request.get("/api/dashboards/" + target.id)).json();
    expect(pinned.widgets[0].options).toEqual({});

    await page.goto(`/app/dashboards/${target.id}`);
    await page.reload();
    await expect(page.getByRole("region", { name: "Pinned answer" })).toBeVisible();

    const everything = [await page.content(), ...(await Promise.all(bodies)), ...logs].join("\n");
    for (const leak of LEAKS) expect(everything).not.toMatch(leak);
  });

  test("handles no-match, 429 and 503 without losing work", async ({ page }) => {
    const asks: string[] = [];
    page.on("request", (r) => {
      if (r.url().endsWith("/api/analytics/ask")) asks.push(r.url());
    });
    await page.goto("/app/dashboards");
    await page.getByRole("button", { name: "Ask Citation Intelligence" }).click();
    const drawer = page.getByTestId("ask-drawer");
    const question = drawer.getByLabel("Your question");
    const ask = drawer.getByRole("button", { name: "Ask", exact: true });

    await question.fill("xyzzy unknown metric");
    await ask.click();
    await expect(drawer.getByText("No governed analysis matches")).toBeVisible();

    await question.fill("__trigger_503__");
    await ask.click();
    await expect(drawer.getByTestId("unavailable-notice")).toBeVisible();

    await question.fill("__trigger_429__");
    await ask.click();
    await expect(drawer.getByTestId("fair-use-notice")).toContainText("about 45 seconds");
    await expect(question).toHaveValue("__trigger_429__");
    await expect(ask).toBeDisabled();
    await expect(drawer.getByText("No governed analysis matches")).toBeVisible();
    await expect(drawer.getByTestId("credit-badge")).toBeVisible();

    await drawer.getByRole("button", { name: "Browse governed recipes" }).click();
    await drawer.getByRole("button", { name: /Share of voice by provider/ }).first().click();
    await drawer.getByRole("button", { name: "Run recipe" }).click();
    await expect(drawer.getByTestId("widget-preview")).toBeVisible();
    expect(asks).toHaveLength(3);
  });

  test("exposes no keys or SQL on success, denial, unavailability or the fair-use limit", async ({ page, request }) => {
    const direct = await request.post(`${MOCK_API_ORIGIN}/v1/analytics/ask`, { data: { question: "__leak__" } });
    expect(await direct.text()).toContain("sk-mockmockmockmock");

    const seen: Promise<string>[] = [];
    page.on("console", (message) => seen.push(Promise.resolve(message.text())));
    page.on("response", (response) => {
      if (new URL(response.url()).pathname.startsWith("/api/")) seen.push(response.text().catch(() => ""));
    });
    await page.goto("/app/dashboards");
    await page.getByRole("button", { name: "Ask Citation Intelligence" }).click();
    const drawer = page.getByTestId("ask-drawer");
    for (const [status, text] of [
      [200, "compare my share of voice across providers"],
      [403, "credit billing __no_billing__"],
      [503, "__trigger_503__"],
      [429, "__trigger_429__"],
    ] as const) {
      await drawer.getByLabel("Your question").fill(text + " __leak__");
      const answered = page.waitForResponse("**/api/analytics/ask");
      await drawer.getByRole("button", { name: "Ask", exact: true }).click();
      const response = await answered;
      expect(response.status()).toBe(status);
      await expect(drawer.getByRole("button", { name: "Ask", exact: true })).toBeVisible();
      seen.push(Promise.resolve(await drawer.innerText()));
    }
    await expect(drawer.getByTestId("fair-use-notice")).toContainText("fair-use limit");
    const storage = await page.evaluate(() => JSON.stringify([{ ...localStorage }, { ...sessionStorage }]));
    const everything = [storage, await page.content(), ...(await Promise.all(seen))].join("\n");
    for (const leak of [...LEAKS, /leaked_fixture_table/]) expect(everything).not.toMatch(leak);
  });
});

test("viewer gets a read-only dashboard with session filters and questions", async ({ page, request }) => {
  const name = unique("__viewer__");
  const { id } = await createDashboard(request, { name, template_id: "executive_overview" });
  await rewriteList(page, (body) => ({ ...body, permissions: { can_write: false, can_view_billing: false } }));

  await page.goto("/app/dashboards");
  await expect(card(page, name)).toBeVisible();
  await expect(page.getByRole("button", { name: LIBRARY_WRITES })).toHaveCount(0);

  await page.goto(`/app/dashboards/${id}`);
  await expect(items(page)).toHaveCount(5);
  await expect(page.getByRole("button", { name: /Edit details|Edit layout|Add widget|^Share$/ })).toHaveCount(0);
  const filters = page.getByRole("region", { name: "Global filters" });
  await filters.getByRole("button", { name: "7d" }).click();
  await expect(filters.getByText(/this session only/)).toBeVisible();
  await expect(filters.getByRole("button", { name: "Save preset" })).toHaveCount(0);
  await expect(
    page.getByRole("region", { name: "Share of Voice", exact: true }).getByTestId("kpi-value"),
  ).toHaveText("61.5%");

  await page.getByRole("button", { name: "Ask Citation Intelligence" }).click();
  const drawer = page.getByTestId("ask-drawer");
  await drawer.getByLabel("Your question").fill("compare my share of voice across providers");
  await drawer.getByRole("button", { name: "Ask", exact: true }).click();
  await expect(drawer.getByText(/cannot be pinned/)).toBeVisible();
  await expect(drawer.getByRole("button", { name: "Pin to Dashboard" })).toHaveCount(0);

  const denied = await page.request.post(`/api/dashboards/${id}/pin`);
  expect(denied.status()).toBe(403);
});

test("missing permissions and a failed list load both leave the UI read-only", async ({ page, request }) => {
  const name = unique("__no_permissions__");
  const { id } = await createDashboard(request, { name });
  await rewriteList(page, ({ permissions, ...body }) => {
    void permissions;
    return body;
  });

  await page.goto("/app/dashboards");
  await expect(card(page, name)).toBeVisible();
  await expect(page.getByRole("button", { name: LIBRARY_WRITES })).toHaveCount(0);
  await page.goto(`/app/dashboards/${id}`);
  await expect(page.getByText("This dashboard has no widgets yet.")).toBeVisible();
  await expect(page.getByRole("button", { name: /Edit details|Edit layout|Add widget|^Share$/ })).toHaveCount(0);

  await page.unrouteAll();
  await page.route("**/api/dashboards", (route) =>
    route.fulfill({ status: 500, json: { error: "internal_error", message: "the request could not be completed" } }),
  );
  await page.goto("/app/dashboards");
  await expect(page.getByRole("alert").filter({ hasText: "could not be completed" })).toBeVisible();
  await expect(page.getByRole("button", { name: LIBRARY_WRITES })).toHaveCount(0);
});

test("without owners, admins, and billing members, billing data is withheld and billing actions are denied inline", async ({
  page,
  request,
}) => {
  let name = unique("Billing");
  const { id } = await createDashboard(request, { name });
  for (const [recipe_id, title] of [
    ["provider_sov_comparison", "Visibility"],
    ["credit_burn_and_margin_forecast", "Credit burn"],
  ]) {
    const added = await request.post(`/api/dashboards/${id}/widgets`, {
      data: { recipe_id, recipe_version: 1, widget_type: "kpi", title, params: { window_days: 30 } },
    });
    expect(added.status()).toBe(201);
  }
  name = `${name} __no_billing__`;
  expect((await request.patch(`/api/dashboards/${id}`, { data: { name } })).status()).toBe(200);
  const denial = "Billing analytics are only visible to owners, admins, and billing members.";

  await page.goto(`/app/dashboards/${id}`);
  const billing = page.getByRole("region", { name: "Credit burn", exact: true });
  const expectWithheld = async () => {
    await expect(billing.getByTestId("widget-withheld")).toContainText(denial);
    await expect(billing.getByTestId("kpi-value")).toHaveCount(0);
    await expect(billing.getByTestId("lineage-badge")).toHaveCount(0);
  };
  await expectWithheld();
  const visibility = page.getByRole("region", { name: "Visibility", exact: true });
  await expect(visibility.getByTestId("kpi-value")).toHaveText("45.2%");
  await page.getByRole("region", { name: "Global filters" }).getByRole("button", { name: "7d" }).click();
  await expect(visibility.getByTestId("kpi-value")).toHaveText("61.5%");
  await expectWithheld();

  await page.getByRole("button", { name: "Add widget" }).click();
  const dialog = page.getByTestId("add-widget-dialog");
  await dialog.getByRole("button", { name: /Run Credit burn and margin forecast/ }).click();
  await dialog.getByRole("button", { name: "Add to dashboard" }).click();
  await expect(dialog.getByRole("alert")).toHaveText(denial);
  await dialog.getByRole("button", { name: "Close" }).click();
  await expect(items(page)).toHaveCount(2);

  await page.goto("/app/dashboards");
  await expect(page.getByRole("button", { name: `Duplicate ${name}` })).toBeDisabled();
  await expect(card(page, `${name} (copy)`)).toHaveCount(0);

  await expect(card(page, name).getByText("Duplicate and new share links are unavailable because you do not have permission")).toBeVisible();
  await page.getByRole("button", { name: `Share ${name}` }).click();
  const share = page.getByTestId("share-dialog");
  await expect(share.getByRole("button", { name: "Create share link" })).toBeDisabled();
  await expect(share.getByText("No share links yet.")).toBeVisible();
  await share.getByRole("button", { name: "Close" }).click();

  await page.getByRole("button", { name: "Ask Citation Intelligence" }).click();
  const drawer = page.getByTestId("ask-drawer");
  const question = drawer.getByLabel("Your question");
  await question.fill("how many run credits did we burn __no_billing__");
  await drawer.getByRole("button", { name: "Ask", exact: true }).click();
  await expect(drawer.getByRole("alert")).toHaveText(denial);
  await expect(question).toHaveValue("how many run credits did we burn __no_billing__");
  await expect(drawer.getByTestId("answer-text")).toHaveCount(0);
  await expect(drawer.getByTestId("widget-preview")).toHaveCount(0);
});

test.describe("AC5 design system and accessibility", () => {
  for (const theme of ["light", "dark"] as const) {
    test(`tokens and fonts in ${theme}`, async ({ page }) => {
      await page.addInitScript((t) => window.localStorage.setItem("anseo-theme", t), theme);
      await page.goto("/app/dashboards");
      await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
      const computed = await page.evaluate(() => {
        const root = getComputedStyle(document.documentElement);
        return {
          bg: root.getPropertyValue("--bg").trim().toLowerCase(),
          accent: root.getPropertyValue("--accent").trim().toLowerCase(),
          heading: getComputedStyle(document.querySelector("h1")!).fontFamily,
          body: getComputedStyle(document.body).fontFamily,
          all: `${root.getPropertyValue("--font-mono")} ${root.getPropertyValue("--font-body")}`,
        };
      });
      expect(computed.bg).toBe(theme === "light" ? "#fafaf7" : "#08090a");
      expect(computed.accent).toBe(theme === "light" ? "#0071a6" : "#46afec");
      expect(computed.heading).toMatch(/Instrument.?Serif/i);
      expect(computed.body).toMatch(/Plus.?Jakarta/i);
      expect(computed.all).toMatch(/IBM.?Plex.?Mono/i);
      expect(computed.all).not.toMatch(/JetBrains/i);
    });

    for (const width of [375, 768, 1440]) {
      test(`axe and no horizontal overflow in ${theme} at ${width}px`, async ({ page, request, axe }) => {
        const { id } = await createDashboard(request, {
          name: unique("Axe"),
          template_id: "agency_client_report",
        });
        await page.setViewportSize({ width, height: 900 });
        await page.addInitScript((t) => window.localStorage.setItem("anseo-theme", t), theme);

        const noOverflow = async () => {
          const overflow = await page.evaluate(
            () => document.documentElement.scrollWidth - document.documentElement.clientWidth,
          );
          expect(overflow).toBeLessThanOrEqual(0);
        };

        await page.goto("/app/dashboards");
        await expect(page.getByTestId("dashboard-card").first()).toBeVisible();
        await noOverflow();
        await axe();

        await page.goto(`/app/dashboards/${id}`);
        await expect(items(page)).toHaveCount(4);
        await expect(page.getByTestId("lineage-badge")).toHaveCount(4);
        await noOverflow();
        await axe();
        if (width < 768) {
          const lefts = await items(page).evaluateAll((n) => n.map((e) => Math.round(e.getBoundingClientRect().left)));
          expect(new Set(lefts).size).toBe(1);
        }

        await page.getByRole("button", { name: "Ask Citation Intelligence" }).click();
        const drawer = page.getByTestId("ask-drawer");
        await drawer.getByLabel("Your question").fill("compare my share of voice across providers");
        await drawer.getByRole("button", { name: "Ask", exact: true }).click();
        await expect(drawer.getByTestId("widget-preview")).toBeVisible();
        await noOverflow();
        await axe();
      });
    }
  }
});

test.describe("session filter regressions", () => {
  async function savedDashboard(request: APIRequestContext) {
    const { id } = await createDashboard(request, { name: unique("Session") });
    const added = await request.post("/api/dashboards/" + id + "/widgets", {
      data: {
        recipe_id: "provider_sov_comparison",
        recipe_version: 1,
        widget_type: "kpi",
        title: "Original widget",
        params: { window_days: 90 },
        x: 0,
        y: 0,
        w: 6,
        h: 4,
      },
    });
    expect(added.status()).toBe(201);
    return id;
  }

  test("clearing every session filter shows widget defaults without changing saved filters", async ({ page, request }) => {
    const id = await savedDashboard(request);
    const savedFilters = { window_days: 7 };
    const patched = await request.patch("/api/dashboards/" + id, { data: { global_filters: savedFilters } });
    expect(patched.status()).toBe(200);

    await page.goto("/app/dashboards/" + id);
    const original = page.getByRole("region", { name: "Original widget", exact: true });
    const filters = page.getByRole("region", { name: "Global filters" });
    await expect(original.getByTestId("kpi-value")).toHaveText("61.5%");

    const refreshed = page.waitForResponse((r) => {
      const url = new URL(r.url());
      return url.pathname === "/api/dashboards/" + id + "/data";
    });
    await filters.getByRole("button", { name: "Widget default" }).click();
    const response = await refreshed;
    expect(response.status()).toBe(200);
    expect((await response.json()).global_filters).toEqual({});

    // The widget's own 90-day window applies once the saved filters are cleared.
    await expect(original.getByTestId("kpi-value")).toHaveText("38%");

    const stored = await (await request.get("/api/dashboards/" + id)).json();
    expect(stored.global_filters).toEqual(savedFilters);
    await page.reload();
    await expect(original.getByTestId("kpi-value")).toHaveText("61.5%");
  });

  test("a widget added while session filters are active renders with those filters", async ({ page, request }) => {
    const id = await savedDashboard(request);
    await page.goto("/app/dashboards/" + id);
    const original = page.getByRole("region", { name: "Original widget", exact: true });
    await expect(original.getByTestId("kpi-value")).toHaveText("38%");

    const filters = page.getByRole("region", { name: "Global filters" });
    await filters.getByRole("button", { name: "7d" }).click();
    await expect(original.getByTestId("kpi-value")).toHaveText("61.5%");

    await page.getByRole("button", { name: "Add widget" }).click();
    const dialog = page.getByTestId("add-widget-dialog");
    await dialog.getByRole("button", { name: /Share of voice by provider/ }).click();
    await dialog.getByRole("radio", { name: /KPI stat/ }).check();
    await dialog.getByLabel("Widget title").fill("Added during session");
    await dialog.getByRole("button", { name: "Add to dashboard" }).click();

    const added = page.getByRole("region", { name: "Added during session", exact: true });
    await expect(added.getByTestId("kpi-value")).toHaveText("61.5%");
    await expect(original.getByTestId("kpi-value")).toHaveText("61.5%");
    await expect(filters.getByRole("button", { name: "7d" })).toHaveAttribute("aria-pressed", "true");

    const stored = await (await request.get("/api/dashboards/" + id)).json();
    expect(stored.global_filters).toEqual({});
  });
  test("a failed session filter read shows an error instead of loading forever", async ({ page, request }) => {
    const id = await savedDashboard(request);
    await page.goto("/app/dashboards/" + id);
    const original = page.getByRole("region", { name: "Original widget", exact: true });
    await expect(original.getByTestId("kpi-value")).toHaveText("38%");

    const filters = page.getByRole("region", { name: "Global filters" });
    await filters.getByLabel("Domain").fill("unknown-domain.example");
    await filters.getByRole("button", { name: "Apply domain" }).click();
    await expect(original).toContainText("This widget could not be loaded with the selected filters.");
    await expect(original.locator('[data-state="loading"]')).toHaveCount(0);
    await expect(filters.getByRole("alert")).toBeVisible();

    await filters.getByRole("button", { name: "Reset to saved" }).click();
    await expect(original.getByTestId("kpi-value")).toHaveText("38%");
  });
});

test("rejects a cross-origin write and allows a same-origin one", async ({ request, baseURL }) => {
  const name = unique("CrossOrigin");
  const rejected = await request.post("/api/dashboards", {
    data: { name },
    headers: { Origin: "http://attacker.example" },
  });
  expect(rejected.status()).toBe(403);
  expect((await rejected.json()).error).toBe("cross_origin_forbidden");
  expect(rejected.headers()["cache-control"]).toContain("no-store");
  const list = await (await request.get("/api/dashboards")).json();
  expect(list.dashboards.map((d: { name: string }) => d.name)).not.toContain(name);

  const accepted = await request.post("/api/dashboards", {
    data: { name },
    headers: { Origin: new URL(baseURL!).origin },
  });
  expect(accepted.status()).toBe(201);
});

test("shows single points and a scale for a sparse time series", async ({ page, request }) => {
  const { id } = await createDashboard(request, { name: unique("__sparse__"), template_id: "executive_overview" });
  await page.goto(`/app/dashboards/${id}`);
  const trend = page.getByRole("region", { name: "Citation Trend" });
  const markers = trend.getByTestId("point-marker");
  await expect(markers.first()).toBeVisible();
  const box = (await markers.first().boundingBox())!;
  expect(box.width).toBeCloseTo(box.height, 0);
  await expect(trend.getByTestId("y-tick").first()).toHaveText("0");
});

test("keeps the project switcher usable in the mobile menu", async ({ page }) => {
  await page.setViewportSize({ width: 375, height: 800 });
  await page.goto("/app/dashboards");
  const menu = page.getByTestId("mobile-nav");
  await menu.getByText("Menu").click();
  await menu.getByTestId("project-switcher").click();
  const options = menu.getByTestId("project-switcher-menu");
  await expect(options).toBeVisible();
  const box = (await options.boundingBox())!;
  expect(box.x).toBeGreaterThanOrEqual(0);
  expect(box.x + box.width).toBeLessThanOrEqual(375);
  // Trial click: fails if the dropdown is clipped or covered.
  await options.getByRole("option").first().click({ trial: true });
});

test("a rate-limited share link keeps its status and retry time", async ({ page, request }) => {
  const { id } = await createDashboard(request, { name: unique("Busy __share_rate_limited__") });
  const link = await request.post("/api/dashboards/" + id + "/share-links", { data: {} });
  expect(link.status()).toBe(201);
  const { token } = await link.json();
  const response = await request.get("/api/shared/dashboards/" + token);
  expect(response.status()).toBe(429);
  expect(response.headers()["retry-after"]).toBe("3");
  expect(response.headers()["cache-control"]).toContain("no-store");
  expect(await response.json()).toEqual({
    error: "rate_limited",
    message: "too many requests for this shared dashboard; retry later",
  });

  await page.goto("/shared/dashboards/" + token);
  const notice = page.getByTestId("shared-rate-limited");
  await expect(notice).toContainText("You can try again in about 3 seconds.");
  const retry = notice.getByRole("button", { name: "Try again" });
  await expect(retry).toBeEnabled();
  const again = page.waitForResponse("**/api/shared/dashboards/" + token);
  await retry.click();
  expect((await again).status()).toBe(429);
  await expect(notice).toContainText("This dashboard is busy right now.");
});

test("a withheld widget on a shared dashboard has one neutral notice", async ({ page, request }) => {
  const { id } = await createDashboard(request, {
    name: unique("Shared hidden"),
    template_id: "executive_overview",
  });
  // A billing widget added after the link was created is withheld on that link.
  const link = await request.post("/api/dashboards/" + id + "/share-links", { data: {} });
  const { token } = await link.json();
  const added = await request.post("/api/dashboards/" + id + "/widgets", {
    data: { recipe_id: "credit_burn_and_margin_forecast", recipe_version: 1, widget_type: "kpi", title: "Credit burn", params: { window_days: 30 } },
  });
  expect(added.status()).toBe(201);

  await page.goto("/shared/dashboards/" + token);
  const notice = "This widget isn't available on this shared dashboard.";
  const withheld = page.getByRole("region", { name: notice });
  await expect(withheld).toHaveText(notice);
  await expect(withheld.getByRole("heading")).toHaveCount(0);
  await expect(page.getByText(/Billing analytics|Widget withheld|Credit burn/)).toHaveCount(0);
});

test("the mock serves anomalies only under /v1, like the API", async ({ request }) => {
  expect((await request.get(`${MOCK_API_ORIGIN}/anomalies?window=7d`)).status()).toBe(404);
  expect((await request.get(`${MOCK_API_ORIGIN}/v1/anomalies?window=7d`)).status()).toBe(200);
  expect((await request.get("/api/analytics/anomalies?window=7d")).status()).toBe(200);
});
