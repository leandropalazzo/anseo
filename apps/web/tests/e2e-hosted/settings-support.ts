// Shared by the hosted settings browser tests (Story 66.7). Everything runs on
// the local mock stack: no Stripe, WorkOS or model provider is contacted.

import type { Browser, Page } from "@playwright/test";

import { API_PORT } from "../support/hosted-ports.mjs";

/** The fake hosted API started by tests/support/hosted-stack.mjs. */
const FAKE_API = `http://127.0.0.1:${API_PORT}`;

export type Plan = "free" | "starter" | "pro" | "agency" | "enterprise";
export type Section = "billing" | "provider-keys" | "analytics-keys";

/** Test users by role. All but `pat` and `bob` belong to Org A. */
export const USERS = {
  owner: "olivia",
  admin: "adam",
  billing: "bill",
  operator: "alice",
  viewer: "vera",
  /** Owner of Org C, which starts on the Free plan. */
  freeOwner: "pat",
} as const;

export const SECRET = "sk-test-NEVER-SHOWN-0123456789wxyz";

async function control(body: unknown): Promise<void> {
  const response = await fetch(`${FAKE_API}/__test/settings`, {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(body),
  });
  if (!response.ok) throw new Error(`fake API control answered ${response.status}`);
}

/** Default plans (Org A: Agency, Org B: Starter, Org C: Free) and no stored keys. */
export const resetSettings = () => control({ reset: true });

/** Put Org A on a plan. */
export const setPlan = (plan: Plan) => control({ plans: { org_test_a: plan } });

/** Stand in for the Stripe-hosted pages the API's addresses point at. */
export async function stubStripe(page: Page): Promise<void> {
  await page.route(/^https:\/\/(checkout|billing)\.stripe\.test\//, (route) =>
    route.fulfill({
      contentType: "text/html",
      body: "<!doctype html><html lang=\"en\"><title>Mock Stripe page</title><h1>Mock Stripe page</h1></html>",
    }),
  );
}

/** Sign in through the mock AuthKit page and land on a settings screen. */
export async function openSettings(page: Page, user: string, section?: Section): Promise<void> {
  await page.goto(section ? `/settings?section=${section}` : "/settings");
  await page.getByRole("link", { name: `Continue as ${user}`, exact: true }).click();
  await page.getByTestId("settings-page").waitFor({ state: "visible" });
}

/** A write from the signed-in page itself, as the screens make it. */
export async function writeFromPage(page: Page, path: string, body: unknown, method = "POST") {
  return page.evaluate(
    async ([target, verb, payload]) => {
      const response = await fetch(target, {
        method: verb,
        headers: { "Content-Type": "application/json" },
        body: payload,
      });
      return { status: response.status, text: await response.text() };
    },
    [path, method, JSON.stringify(body)] as const,
  );
}

/** Store a provider key for Org A's first project and an analytics endpoint, as the Owner. */
export async function seedKeys(browser: Browser, baseURL: string): Promise<void> {
  const context = await browser.newContext({ baseURL });
  const page = await context.newPage();
  try {
    await openSettings(page, USERS.owner);
    const projects = await page.evaluate(async () => {
      const response = await fetch("/api/projects");
      return (await response.json()) as { projects: Array<{ project_id: string; name: string }> };
    });
    for (const project of projects.projects) {
      const saved = await writeFromPage(page, `/api/projects/${project.project_id}/providers/byo-key`, {
        provider: "anthropic",
        api_key: SECRET,
      });
      if (saved.status >= 300) throw new Error(`seeding a provider key answered ${saved.status}`);
    }
    const endpoint = await writeFromPage(page, "/api/analytics/byok", {
      base_url: "https://llm.example.test/v1",
      model: "model-a",
      api_key: SECRET,
    });
    if (endpoint.status >= 300) throw new Error(`seeding the analytics endpoint answered ${endpoint.status}`);
  } finally {
    await context.close();
  }
}

/** Every place a browser could keep or show a secret. */
export async function secretVisibleIn(page: Page, secret: string): Promise<string[]> {
  const found = await page.evaluate((value) => {
    const places: string[] = [];
    if (document.documentElement.outerHTML.includes(value)) places.push("page");
    for (const input of Array.from(document.querySelectorAll("input, textarea"))) {
      if ((input as HTMLInputElement).value.includes(value)) places.push("form field");
    }
    for (const [name, store] of [["localStorage", window.localStorage], ["sessionStorage", window.sessionStorage]] as const) {
      for (let i = 0; i < store.length; i += 1) {
        const key = store.key(i) ?? "";
        if (key.includes(value) || (store.getItem(key) ?? "").includes(value)) places.push(name);
      }
    }
    if (document.cookie.includes(value)) places.push("document.cookie");
    return places;
  }, secret);
  const cookies = await page.context().cookies();
  if (cookies.some((cookie) => cookie.value.includes(secret))) found.push("cookie jar");
  return found;
}
