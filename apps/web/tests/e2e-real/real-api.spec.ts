// Story 66.2 end to end against the real API: per-user tokens, roles, projects
// and isolation between users and organizations. Seeded by real-stack.mjs.

import type { Browser, Page } from "@playwright/test";

import { expect, test } from "@playwright/test";

import { PROJECTS, promptName } from "../support/real-fixtures.mjs";

async function signedIn(browser: Browser, user: string, path = "/") {
  const context = await browser.newContext();
  const page = await context.newPage();
  await page.goto(path);
  await page.getByRole("link", { name: `Continue as ${user}`, exact: true }).click();
  await page.waitForURL((url) => url.port === new URL(test.info().project.use.baseURL as string).port);
  return page;
}

/** A same-origin call made by the page, as the dashboard's own code would. */
const call = (page: Page, method: string, path: string, body?: unknown) =>
  page.evaluate(
    async ([verb, url, json]) => {
      const response = await fetch(url as string, {
        method: verb as string,
        headers: json ? { "Content-Type": "application/json" } : {},
        body: (json as string | null) ?? undefined,
      });
      return { status: response.status, text: await response.text() };
    },
    [method, path, body === undefined ? null : JSON.stringify(body)] as const,
  );

const projects = async (page: Page) => {
  const { status, text } = await call(page, "GET", "/api/projects");
  expect(status, text).toBe(200);
  return (JSON.parse(text).projects as Array<{ name: string }>).map((p) => p.name).sort();
};

const select = (page: Page, name: string) => call(page, "POST", "/api/projects/select", { name });

test("each user sees only what their organization, role and grants allow", async ({ browser }) => {
  const admin = await signedIn(browser, "admin");
  const operator = await signedIn(browser, "operator");
  const viewer = await signedIn(browser, "viewer");

  await expect(operator.getByTestId("overview-page")).toBeVisible();

  // Interleaved on purpose: nothing may be carried from one user to the next.
  for (let round = 0; round < 2; round += 1) {
    expect(await projects(admin)).toEqual(["alpha-brand", "alpha-second"]);
    expect(await projects(viewer)).toEqual(["beta-brand"]);
    expect(await projects(operator)).toEqual(["alpha-brand"]);
  }

  expect((await select(admin, "alpha-second")).status).toBe(200);
  expect((await select(operator, "alpha-second")).status).toBe(404);
  expect((await select(viewer, "alpha-brand")).status).toBe(404);
});

const ALL_PROJECTS = Object.values(PROJECTS).flat();

/** A server render and a BFF call both carry this project's prompt and no other. */
async function showsOnly(page: Page, project: string) {
  const rendered = await (await page.request.get("/visibility")).text();
  const listed = await call(page, "GET", "/api/prompts");
  expect(listed.status, listed.text).toBe(200);
  for (const body of [rendered, listed.text]) {
    expect(body).toContain(promptName(project));
    for (const other of ALL_PROJECTS.filter((name) => name !== project)) {
      expect(body).not.toContain(promptName(other));
    }
  }
}

test("server renders follow the user and the selected project", async ({ browser }) => {
  const admin = await signedIn(browser, "admin");
  const viewer = await signedIn(browser, "viewer");

  expect((await select(admin, "alpha-brand")).status).toBe(200);
  await showsOnly(admin, "alpha-brand");
  await showsOnly(viewer, "beta-brand");
  expect((await select(admin, "alpha-second")).status).toBe(200);
  await showsOnly(admin, "alpha-second");
  await showsOnly(viewer, "beta-brand");
});

test("roles apply to dashboards, billing widgets and share links", async ({ browser }) => {
  const admin = await signedIn(browser, "admin");
  const operator = await signedIn(browser, "operator");
  const viewer = await signedIn(browser, "viewer");

  const created = await call(admin, "POST", "/api/dashboards", { name: "Credits" });
  expect(created.status, created.text).toBeLessThan(300);
  const { id } = JSON.parse(created.text) as { id: string };
  const widget = await call(admin, "POST", `/api/dashboards/${id}/widgets`, {
    recipe_id: "credit_burn_and_margin_forecast",
    recipe_version: 1,
    widget_type: "kpi",
    title: "Credit burn",
    params: {},
    x: 0,
    y: 0,
    w: 6,
    h: 4,
  });
  expect(widget.status, widget.text).toBeLessThan(300);

  const data = async (page: Page) => {
    const { status, text } = await call(page, "GET", `/api/dashboards/${id}/data`);
    expect(status, text).toBe(200);
    return JSON.parse(text).widgets as Array<{ error?: { code: string } | null }>;
  };
  expect((await data(operator))[0].error?.code).toBe("billing_forbidden");
  expect((await data(admin))[0].error?.code).not.toBe("billing_forbidden");

  // Another organization cannot see it at all.
  expect((await call(viewer, "GET", `/api/dashboards/${id}`)).status).toBe(404);
  expect((await call(viewer, "GET", "/api/dashboards")).text).not.toContain(id);

  // A viewer reads and cannot write.
  expect((await call(viewer, "GET", "/api/dashboards")).status).toBe(200);
  expect((await call(viewer, "POST", "/api/dashboards", { name: "No" })).status).toBe(403);

  const link = await call(admin, "POST", `/api/dashboards/${id}/share-links`, {});
  expect(link.status, link.text).toBeLessThan(300);
  const { token, id: linkId } = JSON.parse(link.text) as { token: string; id: string };
  const anonymous = await browser.newContext();
  const shared = await anonymous.request.get(`/api/shared/dashboards/${token}`);
  expect(shared.status()).toBe(200);
  expect(shared.headers()["set-cookie"]).toBeUndefined();

  expect((await call(admin, "DELETE", `/api/dashboards/${id}/share-links/${linkId}`)).status).toBe(204);
  expect((await anonymous.request.get(`/api/shared/dashboards/${token}`)).status()).toBe(404);
});

test("a billing member gets no project and no project data", async ({ browser }) => {
  const biller = await signedIn(browser, "biller");
  expect((await call(biller, "GET", "/api/projects")).status).toBe(403);
  const cookies = await biller.context().cookies();
  expect(cookies.map((cookie) => cookie.name)).not.toContain("anseo_project");

  // The refused run list renders as unavailable, never as sample rows.
  await biller.goto("/runs");
  await expect(biller.getByTestId("runs-page")).toContainText("Runs could not be loaded");
  await expect(biller.getByTestId("runs-table")).toHaveCount(0);
});

test("choosing an organization switches the data with it", async ({ browser }) => {
  const multi = await signedIn(browser, "multi");
  await expect(multi.getByTestId("select-organization-page")).toBeVisible();
  await multi.getByRole("button", { name: "Org B" }).click();
  await multi.getByRole("link", { name: "Continue as multi", exact: true }).click();
  await expect(multi.getByTestId("account-menu")).toBeVisible();
  expect(await projects(multi)).toEqual(["beta-brand"]);
});

test("a known user in an unknown organization sees the no-workspace page", async ({ browser }) => {
  const orphan = await signedIn(browser, "orphan");
  await expect(orphan).toHaveURL(/\/no-workspace$/);
  await expect(orphan.getByTestId("no-workspace-page")).toContainText("orphan@example.test");
});

test("an identity the API does not know sees the no-workspace page", async ({ browser }) => {
  const stranger = await signedIn(browser, "stranger");
  await expect(stranger.getByTestId("no-workspace-page")).toContainText("stranger@example.test");
  await stranger.getByTestId("sign-out").click();
  await expect(stranger.getByRole("heading", { name: "Mock AuthKit sign-in" })).toBeVisible();
});

test("an Owner and a Viewer see different dashboard controls", async ({ browser }) => {
  const owner = await signedIn(browser, "owner", "/app/dashboards");
  await expect(owner.getByRole("button", { name: "New dashboard" })).toBeVisible();
  await expect(owner.getByText("You have read-only access to these dashboards.")).toHaveCount(0);

  const viewer = await signedIn(browser, "viewer-a", "/app/dashboards");
  await expect(viewer.getByText("You have read-only access to these dashboards.")).toBeVisible();
  await expect(viewer.getByRole("button", { name: "New dashboard" })).toHaveCount(0);
  await expect(viewer.getByRole("button", { name: /^Delete / })).toHaveCount(0);
});
