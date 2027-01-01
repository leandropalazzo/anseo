// Story 66.7 walkthrough: the hosted settings screens for billing, project
// provider keys and analytics model keys, by role and plan, against the local
// mock stack (`pnpm test:e2e:hosted`). No Stripe page is ever opened: the
// addresses the fake API returns are answered by a stub.

import { expect, test } from "../e2e/fixtures";

import {
  openSettings,
  resetSettings,
  SECRET,
  secretVisibleIn,
  seedKeys,
  setPlan,
  stubStripe,
  USERS,
  writeFromPage,
} from "./settings-support";

test.beforeEach(async () => {
  await resetSettings();
});

const PRICE = /[$€£]\s?\d|\d\s?(USD|EUR|GBP)\b/;

// ──────────────────────────────── billing ────────────────────────────────

test("an Owner sees the plan and balance, buys credits and opens the portal at the API's addresses", async ({
  page,
  axe,
}) => {
  await stubStripe(page);
  await openSettings(page, USERS.owner, "billing");
  const billing = page.getByTestId("hosted-billing");
  await expect(page.getByTestId("billing-plan")).toHaveText("Agency");
  await expect(page.getByTestId("billing-monthly")).toHaveText("12,000");
  await expect(page.getByTestId("billing-topup")).toHaveText("2,400");
  await expect(page.getByTestId("billing-total")).toHaveText("14,400");
  expect(await billing.innerText()).not.toMatch(PRICE);
  await axe('[data-testid="settings-page"]');

  // The addresses are the ones the fake API returns for this pack and
  // organization. The response body cannot be read once the page has left.
  const [bought] = await Promise.all([
    page.waitForRequest((request) => request.url().endsWith("/api/billing/credit-packs/checkout")),
    page.getByTestId("billing-buy-boost_750").click(),
  ]);
  expect(bought.postDataJSON()).toEqual({ pack_sku: "boost_750" });
  await page.waitForURL("https://checkout.stripe.test/c/pay/cs_test_pack_boost_750");
  await expect(page.getByRole("heading", { name: "Mock Stripe page" })).toBeVisible();

  await page.goto("/settings?section=billing");
  await page.getByTestId("billing-portal").click();
  await page.waitForURL("https://billing.stripe.test/p/session/test_org_test_a");
});

test("an Owner on the Free plan starts a plan checkout, and a refusal is explained", async ({ page }) => {
  await stubStripe(page);
  await openSettings(page, USERS.freeOwner, "billing");
  await expect(page.getByTestId("billing-plan")).toHaveText("Free");

  await page.getByTestId("billing-portal").click();
  await expect(page.getByTestId("billing-action-error")).toContainText("Complete a checkout first");
  await page.getByTestId("billing-interval-choice").selectOption("year");
  await page.getByTestId("billing-plan-checkout").click();
  await expect(page.getByTestId("billing-action-error")).toContainText("Annual billing is not available");
  await expect(page).toHaveURL(/\/settings/);

  await page.getByTestId("billing-interval-choice").selectOption("month");
  await page.getByTestId("billing-plan-choice").selectOption("pro");
  const [sent] = await Promise.all([
    page.waitForRequest((request) => request.url().endsWith("/api/billing/checkout")),
    page.getByTestId("billing-plan-checkout").click(),
  ]);
  // The browser names the plan and interval only.
  expect(sent.postDataJSON()).toEqual({ plan: "pro", interval: "month" });
  await page.waitForURL("https://checkout.stripe.test/c/pay/cs_test_plan_pro_month");
});

test("an Admin sees billing read-only", async ({ page, axe }) => {
  await openSettings(page, USERS.admin, "billing");
  const billing = page.getByTestId("hosted-billing");
  await expect(page.getByTestId("billing-plan")).toHaveText("Agency");
  await expect(page.getByTestId("billing-total")).toHaveText("14,400");
  await expect(page.getByTestId("billing-read-only")).toBeVisible();
  await expect(billing.getByRole("button")).toHaveCount(0);
  await axe('[data-testid="settings-page"]');
  // And the API refuses the actions it was not offered.
  for (const path of ["/api/billing/portal", "/api/billing/credit-packs/checkout"]) {
    const refused = await writeFromPage(page, path, { pack_sku: "boost_750" });
    expect(refused.status).toBe(403);
    expect(refused.text).toContain("auth_forbidden");
  }
});

test("a Billing member lands on billing, with its actions and no key screens", async ({ page }) => {
  await openSettings(page, USERS.billing);
  await expect(page.getByTestId("hosted-billing")).toBeVisible();
  await expect(page.getByTestId("billing-portal")).toBeVisible();
  await expect(page.getByTestId("billing-buy-growth_2400")).toBeVisible();
  await expect(page.getByTestId("settings-section-provider-keys")).toHaveCount(0);
  await expect(page.getByTestId("settings-section-analytics-keys")).toHaveCount(0);
  const refused = await page.evaluate(async () => (await fetch("/api/analytics/byok")).status);
  expect(refused).toBe(403);
});

test("an Operator and a Viewer have no billing screen", async ({ page }) => {
  for (const user of [USERS.operator, USERS.viewer]) {
    await page.context().clearCookies();
    await openSettings(page, user, "billing");
    await expect(page.getByTestId("settings-section-provider-keys")).toBeVisible();
    await expect(page.getByTestId("settings-section-billing")).toHaveCount(0);
    await expect(page.getByTestId("hosted-billing")).toHaveCount(0);
    const refused = await page.evaluate(async () => (await fetch("/api/billing/credits")).status);
    expect(refused).toBe(403);
  }
});

// ─────────────────────────── project provider keys ───────────────────────────

test("an Operator sets, rotates and removes a provider key, and the secret is kept nowhere", async ({ page, axe }) => {
  const bodies: string[] = [];
  page.on("response", async (response) => {
    if (!new URL(response.url()).pathname.startsWith("/api/")) return;
    bodies.push(await response.text().catch(() => ""));
  });

  /** Every call the screen makes for provider keys: verb and path. */
  const keyCalls: string[] = [];
  page.on("request", (request) => {
    const { pathname } = new URL(request.url());
    if (pathname.endsWith("/providers/byo-key")) keyCalls.push(`${request.method()} ${pathname}`);
  });

  await openSettings(page, USERS.operator, "provider-keys");
  await expect(page.getByTestId("provider-keys-none")).toBeVisible();
  await axe('[data-testid="settings-page"]');
  // The project is named by the id the project list gives: a ULID. The fake
  // API, like the real one, reads only a UUID on the key path, so each step
  // below works only if this app's route converts it.
  const projectId = await page.getByTestId("provider-keys-project").inputValue();
  expect(projectId).toMatch(/^[0-7][0-9A-HJKMNP-TV-Z]{25}$/);

  await page.getByTestId("provider-keys-provider").selectOption("openai");
  await page.getByTestId("provider-keys-secret").fill(SECRET);
  await page.getByTestId("provider-keys-save").click();
  const row = page.getByTestId("provider-key-openai");
  await expect(row).toContainText("••••wxyz");
  await expect(page.getByTestId("provider-keys-secret")).toHaveValue("");
  expect(await secretVisibleIn(page, SECRET)).toEqual([]);

  await page.reload();
  await expect(page.getByTestId("provider-key-openai")).toContainText("••••wxyz");
  expect(await secretVisibleIn(page, SECRET)).toEqual([]);
  expect(bodies.join("\n")).not.toContain(SECRET);

  await page.getByRole("button", { name: "Rotate the OpenAI key" }).click();
  await expect(page.getByTestId("provider-keys-secret")).toBeFocused();
  // The focused field shows the focus ring.
  await expect(page.getByTestId("provider-keys-secret")).toHaveCSS("outline-style", "solid");
  await expect(page.getByTestId("provider-keys-secret")).toHaveCSS("outline-width", "2px");
  await page.getByTestId("provider-keys-secret").fill("sk-test-NEVER-SHOWN-9876543210abcd");
  await page.getByTestId("provider-keys-save").click();
  await expect(page.getByTestId("provider-key-openai")).toContainText("••••abcd");

  await page.getByRole("button", { name: "Remove the OpenAI key" }).click();
  await page.getByRole("button", { name: "Confirm removal of the OpenAI key" }).click();
  await expect(page.getByTestId("provider-keys-none")).toBeVisible();

  const path = `/api/projects/${projectId}/providers/byo-key`;
  expect(new Set(keyCalls)).toEqual(new Set([`GET ${path}`, `POST ${path}`, `DELETE ${path}`]));
  expect(keyCalls.filter((made) => made.startsWith("POST"))).toHaveLength(2);
  expect(keyCalls.filter((made) => made.startsWith("DELETE"))).toHaveLength(1);
});

test("a Viewer reads provider-key metadata and cannot write", async ({ page, browser, baseURL }) => {
  await seedKeys(browser, baseURL as string);
  await openSettings(page, USERS.viewer, "provider-keys");
  await expect(page.getByTestId("provider-key-anthropic")).toContainText("••••wxyz");
  await expect(page.getByTestId("provider-keys-read-only")).toBeVisible();
  await expect(page.getByTestId("provider-keys-form")).toHaveCount(0);
  await expect(page.getByTestId("hosted-provider-keys").getByRole("button")).toHaveCount(0);
  expect(await secretVisibleIn(page, SECRET)).toEqual([]);

  const projectId = await page.getByTestId("provider-keys-project").inputValue();
  const refused = await writeFromPage(page, `/api/projects/${projectId}/providers/byo-key`, {
    provider: "openai",
    api_key: SECRET,
  });
  expect(refused.status).toBe(403);
  expect(refused.text).toContain("auth_forbidden");
});

for (const plan of ["free", "starter", "pro"] as const) {
  test(`the ${plan} plan sees managed credits, no key form, and a direct write is refused`, async ({ page, axe }) => {
    await setPlan(plan);
    await openSettings(page, USERS.owner, "provider-keys");
    await expect(page.getByTestId("provider-keys-managed")).toContainText("This plan uses managed credits.");
    await expect(page.getByTestId("provider-keys-managed")).toContainText("Agency and Enterprise");
    await expect(page.getByTestId("provider-keys-form")).toHaveCount(0);
    await expect(page.locator('[data-testid="hosted-provider-keys"] input')).toHaveCount(0);
    await axe('[data-testid="settings-page"]');

    const projectId = await page.getByTestId("provider-keys-project").inputValue();
    const refused = await writeFromPage(page, `/api/projects/${projectId}/providers/byo-key`, {
      provider: "openai",
      api_key: SECRET,
    });
    expect(refused.status).toBe(403);
    expect(JSON.parse(refused.text).error).toBe("byok_requires_agency_or_enterprise");
    expect(refused.text).not.toContain(SECRET);
  });
}

for (const [plan, user, removes] of [
  ["free", USERS.owner, true],
  ["starter", USERS.operator, true],
  ["pro", USERS.viewer, false],
] as const) {
  test(`keys stored before a change to ${plan} are listed as unused for ${user}`, async ({
    page,
    browser,
    baseURL,
    axe,
  }) => {
    await seedKeys(browser, baseURL as string);
    await setPlan(plan);
    await openSettings(page, user, "provider-keys");
    const row = page.getByTestId("provider-key-anthropic");
    await expect(row).toContainText("••••wxyz");
    await expect(page.getByTestId("provider-keys-managed")).toContainText("This plan uses managed credits.");
    await expect(page.getByTestId("provider-keys-unused")).toContainText(
      "These keys are stored but not used on the current plan.",
    );
    await expect(page.getByTestId("provider-keys-form")).toHaveCount(0);
    await expect(page.locator('[data-testid="hosted-provider-keys"] input')).toHaveCount(0);
    await expect(page.getByRole("button", { name: "Rotate the Anthropic key" })).toHaveCount(0);
    await axe('[data-testid="settings-page"]');

    const remove = page.getByRole("button", { name: "Remove the Anthropic key" });
    if (!removes) {
      await expect(remove).toHaveCount(0);
      await expect(page.getByTestId("provider-keys-read-only")).toBeVisible();
      await expect(page.getByTestId("provider-keys-read-only")).toContainText(
        "An Owner, Admin or Operator can remove a key of this project.",
      );
      return;
    }
    await remove.click();
    await expect(page.getByTestId("provider-keys-confirm-text")).toContainText("Remove the Anthropic key from the project");
    await page.getByRole("button", { name: "Confirm removal of the Anthropic key" }).click();
    await expect(row).toHaveCount(0);
    await expect(page.getByTestId("provider-keys-unused")).toHaveCount(0);
    await page.reload();
    await expect(page.getByTestId("provider-keys-managed")).toBeVisible();
    await expect(row).toHaveCount(0);
  });
}

test("the Enterprise plan offers the key form", async ({ page }) => {
  await setPlan("enterprise");
  await openSettings(page, USERS.owner, "provider-keys");
  await expect(page.getByTestId("provider-keys-form")).toBeVisible();
});

test("a write the API refuses for the plan is explained on the screen", async ({ page }) => {
  await openSettings(page, USERS.owner, "provider-keys");
  await page.getByTestId("provider-keys-secret").fill(SECRET);
  // The plan changes after the screen has loaded.
  await setPlan("pro");
  await page.getByTestId("provider-keys-save").click();
  const error = page.getByTestId("provider-keys-action-error");
  await expect(error).toContainText("Agency and Enterprise");
  await expect(error).toContainText("nothing was saved");
  await expect(error).not.toContainText("byok_requires_agency_or_enterprise");
  await expect(page.getByTestId("provider-keys-secret")).toHaveValue("");
  expect(await secretVisibleIn(page, SECRET)).toEqual([]);
});

// ─────────────────────────── analytics model keys ───────────────────────────

test("an Owner sets an analytics endpoint, switches to the managed default and removes it", async ({ page, axe }) => {
  const bodies: string[] = [];
  page.on("response", async (response) => {
    if (!new URL(response.url()).pathname.startsWith("/api/")) return;
    bodies.push(await response.text().catch(() => ""));
  });

  await openSettings(page, USERS.owner, "analytics-keys");
  await expect(page.getByTestId("analytics-keys-none")).toBeVisible();
  await axe('[data-testid="settings-page"]');

  await page.getByTestId("analytics-keys-base-url").fill("https://llm.example.test/v1");
  await page.getByTestId("analytics-keys-model").fill("model-a");
  await page.getByTestId("analytics-keys-secret").fill(SECRET);
  await page.getByTestId("analytics-keys-save").click();
  await expect(page.getByTestId("analytics-keys-metadata")).toContainText("https://llm.example.test/v1");
  await expect(page.getByTestId("analytics-keys-hint")).toHaveText("••••wxyz");
  await expect(page.getByText("Your endpoint is in use")).toBeVisible();
  await expect(page.getByTestId("analytics-keys-secret")).toHaveValue("");
  expect(await secretVisibleIn(page, SECRET)).toEqual([]);
  await axe('[data-testid="settings-page"]');

  await page.reload();
  await expect(page.getByTestId("analytics-keys-hint")).toHaveText("••••wxyz");
  expect(await secretVisibleIn(page, SECRET)).toEqual([]);
  expect(bodies.join("\n")).not.toContain(SECRET);

  await page.getByTestId("analytics-keys-use-default").click();
  await expect(page.getByText("Managed default in use")).toBeVisible();
  await page.getByTestId("analytics-keys-remove").click();
  await page.getByTestId("analytics-keys-confirm-remove").click();
  await expect(page.getByTestId("analytics-keys-none")).toBeVisible();
});

test("an Operator and a Viewer read the analytics key metadata and cannot change it", async ({
  page,
  browser,
  baseURL,
  axe,
}) => {
  await seedKeys(browser, baseURL as string);
  for (const user of [USERS.operator, USERS.viewer]) {
    await page.context().clearCookies();
    await openSettings(page, user, "analytics-keys");
    await expect(page.getByTestId("analytics-keys-metadata")).toContainText("https://llm.example.test/v1");
    await expect(page.getByTestId("analytics-keys-hint")).toHaveText("••••wxyz");
    await expect(page.getByTestId("analytics-keys-read-only")).toBeVisible();
    await expect(page.getByTestId("analytics-keys-forbidden")).toHaveCount(0);
    await expect(page.getByTestId("hosted-analytics-keys").locator("button, input")).toHaveCount(0);
    expect(await secretVisibleIn(page, SECRET)).toEqual([]);
    await axe('[data-testid="settings-page"]');
    for (const [method, path] of [
      ["POST", "/api/analytics/byok"],
      ["DELETE", "/api/analytics/byok"],
      ["POST", "/api/analytics/byok/use-managed-default"],
    ] as const) {
      const refused = await writeFromPage(page, path, {}, method);
      expect(refused.status, `${user} ${method} ${path}`).toBe(403);
      expect(JSON.parse(refused.text).error).toBe("auth_forbidden");
    }
  }
});

test("a plan without its own analytics endpoint sees the managed default and no key form", async ({ page }) => {
  await setPlan("starter");
  await openSettings(page, USERS.admin, "analytics-keys");
  await expect(page.getByTestId("analytics-keys-managed")).toContainText(
    "On this plan, analytics questions can use only the managed default model.",
  );
  await expect(page.getByTestId("analytics-keys-form")).toHaveCount(0);
});

test("with an endpoint stored before a downgrade, a Viewer and an Owner read that questions are refused, and the Owner can switch", async ({
  page,
  browser,
  baseURL,
  axe,
}) => {
  await seedKeys(browser, baseURL as string);
  await setPlan("pro");
  for (const user of [USERS.viewer, USERS.owner]) {
    await page.context().clearCookies();
    await openSettings(page, user, "analytics-keys");
    await expect(page.getByTestId("analytics-keys-earlier-endpoint")).toHaveText(
      "If an endpoint this organization set on an earlier plan is still stored, analytics questions are refused until an Owner or an Admin switches to the managed default.",
    );
    await expect(page.getByTestId("analytics-keys-use-default")).toHaveCount(user === USERS.owner ? 1 : 0);
    await axe('[data-testid="settings-page"]');
  }
  await page.getByTestId("analytics-keys-use-default").click();
  await expect(page.getByTestId("analytics-keys-saved")).toHaveText(
    "Analytics questions now use the managed default model.",
  );

  // Back on a plan that can read it: the endpoint is still stored, and not used.
  await setPlan("agency");
  await page.reload();
  await expect(page.getByText("Managed default in use")).toBeVisible();
  await expect(page.getByTestId("analytics-keys-hint")).toHaveText("••••wxyz");
});

// ─────────────────────── origin and credential rules ───────────────────────

const WRITES: ReadonlyArray<[string, string]> = [
  ["POST", "/api/billing/checkout"],
  ["POST", "/api/billing/credit-packs/checkout"],
  ["POST", "/api/billing/portal"],
  ["POST", "/api/projects/00000000-0000-4000-8000-000000000000/providers/byo-key"],
  ["DELETE", "/api/projects/00000000-0000-4000-8000-000000000000/providers/byo-key?provider=openai"],
  ["POST", "/api/analytics/byok"],
  ["DELETE", "/api/analytics/byok"],
  ["POST", "/api/analytics/byok/use-managed-default"],
];

test("a signed-in write from another site, or with no origin at all, is refused", async ({ page }) => {
  await openSettings(page, USERS.owner);
  const refusedHeaders: Array<Record<string, string>> = [
    { origin: "https://attacker.example", "sec-fetch-site": "cross-site" },
    { origin: "https://attacker.example" },
    {},
  ];
  for (const [method, path] of WRITES) {
    for (const headers of refusedHeaders) {
      // `page.request` carries the session cookie and adds neither header itself.
      const response = await page.request.fetch(path, { method, headers, data: { api_key: SECRET } });
      expect(response.status(), `${method} ${path}`).toBe(403);
      expect((await response.json()).error).toBe("cross_origin_forbidden");
    }
  }
  // Nothing was stored.
  await page.goto("/settings?section=analytics-keys");
  await expect(page.getByTestId("analytics-keys-none")).toBeVisible();
});

test("an API key is not accepted in place of a session", async ({ page, playwright, baseURL }) => {
  const client = await playwright.request.newContext({ baseURL });
  for (const [method, path] of [["GET", "/api/billing/credits"], ["GET", "/api/analytics/byok"], ...WRITES]) {
    const response = await client.fetch(path, {
      method,
      headers: { "x-anseo-api-key": "ak_test_project_key", origin: baseURL as string, "sec-fetch-site": "same-origin" },
      data: method === "GET" ? undefined : {},
    });
    expect(response.status(), `${method} ${path}`).toBe(401);
  }
  await client.dispose();

  // Sent alongside a session it is refused too, and never forwarded.
  await openSettings(page, USERS.owner);
  const withKey = await page.request.get("/api/billing/credits", { headers: { "x-anseo-api-key": "ak_test_project_key" } });
  expect(withKey.status()).toBe(403);
  expect((await withKey.json()).error).toBe("api_key_not_accepted");
});
