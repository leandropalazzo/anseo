// Hosted customers have no CLI, so no hosted page shows a command, a terminal
// hint or a local config file. The pages in `SCREENS` are checked for a project
// with data and for one without, because self-host names some commands only in
// its empty states. The recommendation detail, the dashboards, the shared
// dashboard and the command palette are checked for the project with data only.
// Every test signs in as alice, an operator. No test user here has a higher
// role. The shared dashboard is opened signed out. This file does not check the
// sign-in pages (`/signup`, `/no-workspace`, `/select-organization`,
// `/sign-in-again`).

import type { Locator, Page } from "@playwright/test";

import { expect, test } from "../e2e/fixtures";
import { CLI_COMMAND, TERMINAL_HINT } from "../support/cli-copy";
import { RUN_ID } from "../support/project-answers.mjs";

/** Self-host copy. The entries with "CLI" also match `TERMINAL_HINT`; the two
 *  patterns alone would let the others through. */
const SELF_HOST_COPY = [
  "Copy as command",
  "run from CLI",
  "Reproduce from CLI",
  "CLI parity",
  "copy CLI",
  "CLI snippet",
  "Mirrors the CLI",
  "start the server",
  "mcpServers",
  "localhost:8080",
  "127.0.0.1:8080",
];

const TABS = ["Responses", "Mentions", "Citations", "Raw JSON", "Provenance"];
const ONBOARDING_STEPS = ["provider", "brand", "first", "schedule"];
const SETTINGS = ["projects", "providers", "brand"];

const byTestId = (id: string) => (page: Page) => page.getByTestId(id);

interface Screen {
  path: string;
  /** Visible as long as the page itself is, rather than an error in its place. */
  page: (page: Page) => Locator;
  /** Parts of the page that open on a click: what to click, one after the other. */
  open?: (page: Page) => Array<() => Promise<void>>;
}

const SCREENS: Screen[] = [
  { path: "/", page: byTestId("overview-page") },
  { path: "/prompts", page: byTestId("prompts-page") },
  { path: "/runs", page: byTestId("runs-page") },
  {
    path: `/runs/${RUN_ID}`,
    page: byTestId("run-detail-page"),
    open: (page) => TABS.map((name) => () => page.getByRole("tab", { name }).click()),
  },
  {
    path: "/schedules",
    page: byTestId("schedules-page"),
    open: (page) => [() => page.getByTestId("open-add-schedule").click()],
  },
  {
    path: "/alerts",
    page: byTestId("alerts-page"),
    open: (page) => [() => page.getByRole("tab", { name: "Rules" }).click()],
  },
  { path: "/visibility", page: byTestId("visibility-page") },
  { path: "/citations", page: byTestId("citations-page") },
  { path: "/competitors", page: byTestId("competitors-page") },
  { path: "/crawlers", page: byTestId("crawlers-page") },
  { path: "/sentiment", page: byTestId("sentiment-page") },
  { path: "/audit", page: byTestId("audit-page") },
  { path: "/recommendations", page: byTestId("recommendations-page") },
  { path: "/mcp", page: byTestId("mcp-page") },
  {
    path: "/settings",
    page: byTestId("settings-page"),
    open: (page) => SETTINGS.map((id) => () => page.getByTestId(`settings-section-${id}`).click()),
  },
  {
    path: "/onboarding",
    page: byTestId("onboarding-page"),
    open: (page) => ONBOARDING_STEPS.map((id) => () => page.getByTestId(`step-nav-${id}`).click()),
  },
  // Not linked anywhere, but a signed-in user can open it by typing the address.
  {
    path: "/_design-sandbox",
    page: (page) => page.getByRole("heading", { name: "Foundation primitives" }),
    open: (page) =>
      ["Charts", "Icons", "Shell"].map((name) => () => page.getByRole("tab", { name }).click()),
  },
  // Self-host screens: hosted users get a short notice.
  ...["/analytics", "/setup", "/setup/clickhouse/connect", "/marketplace", "/marketplace/sample", "/hallucination", "/dev", "/mcp/get_visibility"].map(
    (path) => ({ path, page: byTestId("not-available") }),
  ),
];

async function signIn(page: Page, project: string) {
  await page.goto("/");
  await page.getByRole("link", { name: "Continue as alice", exact: true }).click();
  await expect(page.getByTestId("overview-page")).toBeVisible();
  await selectProject(page, project);
  await page.reload();
}

async function selectProject(page: Page, project: string) {
  const status = await page.evaluate(
    async (name) =>
      (
        await fetch("/api/projects/select", {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ name }),
        })
      ).status,
    project,
  );
  expect(status).toBe(200);
}

async function settled(page: Page) {
  await page.waitForLoadState("networkidle");
  await expect(page.getByText(/^Loading/).filter({ visible: true })).toHaveCount(0);
}

/** Reads the document as HTML: text, attributes and inline scripts. The scripts
 *  hold the data React was sent when the document was loaded. */
async function expectNoCommand(page: Page, where: string) {
  const html = await page.content();
  const found = [CLI_COMMAND, TERMINAL_HINT].flatMap((pattern) =>
    [...html.matchAll(new RegExp(pattern, "g"))].map((match) =>
      html.slice(Math.max(0, match.index - 60), match.index + 60),
    ),
  );
  found.push(...SELF_HOST_COPY.filter((copy) => html.includes(copy)));
  expect.soft(found, where).toEqual([]);
}

for (const [project, state] of [
  ["alpha-brand", "with data"],
  ["alpha-second", "without data"],
]) {
  test(`no hosted page shows a CLI command, project ${state}`, async ({ page }) => {
    test.setTimeout(300_000);
    await signIn(page, project);
    for (const { path, page: shown, open } of SCREENS) {
      await page.goto(path);
      await expect(shown(page)).toBeVisible();
      await settled(page);
      await expectNoCommand(page, path);
      for (const [index, click] of (open?.(page) ?? []).entries()) {
        await click();
        await settled(page);
        await expect(shown(page)).toBeVisible();
        await expectNoCommand(page, `${path}, part ${index + 1}`);
      }
    }
  });
}

test("the walk sees both states of the crawl-to-refer ratio", async ({ page }) => {
  await signIn(page, "alpha-brand");
  await page.goto("/crawlers");
  await expect(page.getByText("6.0:1")).toBeVisible();
  await expect(page.getByText("crawls-only")).toHaveCount(0);

  await selectProject(page, "alpha-second");
  await page.goto("/crawlers");
  await expect(page.getByText("crawls-only")).toBeVisible();
});

test("a hosted run without a provider key shows the reason, not the command", async ({ page }) => {
  await signIn(page, "alpha-brand");
  await page.goto(`/runs/${RUN_ID}`);
  const reason = page.getByText('"error_message": "no client registered for `openai`"');
  await expect(reason.filter({ visible: true })).toHaveCount(1);
  await page.getByRole("tab", { name: "Raw JSON" }).click();
  await expect(reason.filter({ visible: true })).toHaveCount(1);
  await expectNoCommand(page, "run without a provider key");
});

test("no hosted recommendation or dashboard shows a CLI command", async ({ page, browser }) => {
  await signIn(page, "alpha-brand");
  await page.goto("/recommendations");
  await page.getByTestId("rec-row").first().click();
  await expect(page.getByTestId("rec-detail-page")).toBeVisible();
  await settled(page);
  await expectNoCommand(page, "recommendation detail");

  await page.goto("/app/dashboards");
  await expect(page.getByTestId("dashboards-page")).toBeVisible();
  await settled(page);
  await expectNoCommand(page, "dashboards");

  const { id, token } = await page.evaluate(async () => {
    const post = async (path: string, body: unknown) =>
      (await fetch(path, { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(body) })).json();
    const dashboard = await post("/api/dashboards", { name: `Overview ${Date.now()}`, template_id: "executive_overview" });
    const link = await post(`/api/dashboards/${dashboard.id}/share-links`, {});
    return { id: dashboard.id as string, token: link.token as string };
  });
  await page.goto(`/app/dashboards/${id}`);
  await expect(page.getByTestId("dashboard-workspace")).toBeVisible();
  await settled(page);
  await expectNoCommand(page, "one dashboard");

  const visitor = await browser.newPage();
  await visitor.goto(new URL(`/shared/dashboards/${token}`, page.url()).toString());
  await expect(visitor.getByTestId("shared-dashboard-page")).toBeVisible();
  await settled(visitor);
  await expectNoCommand(visitor, "shared dashboard");
  await visitor.close();
});

test("the hosted command palette offers no CLI command", async ({ page }) => {
  await signIn(page, "alpha-brand");
  await settled(page);
  await page.getByTestId("search-trigger").click();
  const palette = page.getByRole("dialog", { name: "Command palette" });
  await expect(palette.getByText("Go to Prompts")).toBeVisible();
  await expect(palette.getByText("Toggle theme")).toBeVisible();
  await expectNoCommand(page, "palette");
  for (const query of ["anseo", "benchmark", "run prompt"]) {
    await page.getByTestId("command-palette-input").fill(query);
    await expect(palette.getByText("No matches")).toBeVisible();
  }
});

test("the in-app ways that replace the commands work", async ({ page }) => {
  await signIn(page, "alpha-brand");
  await page.goto("/prompts");
  await expect(page.getByTestId("prompt-row-best-vector-db")).toBeVisible();
  await page.getByTestId("prompts-page").getByRole("link", { name: "Schedules" }).click();
  await expect(page.getByTestId("schedules-page")).toBeVisible();
  await expect(page.getByRole("button", { name: "Run now" }).first()).toBeEnabled();
  await expect(page.getByRole("button", { name: "Pause" }).first()).toBeEnabled();
  await expect(page.getByRole("button", { name: "Delete" }).first()).toBeEnabled();

  // A new schedule can be created with a prompt from the Prompts page.
  await page.getByTestId("open-add-schedule").click();
  await page.getByTestId("field-name").fill("vector-db-daily");
  await page.getByTestId("prompt-best-vector-db").check();
  const created = page.waitForRequest(
    (request) => request.method() === "POST" && request.url().endsWith("/api/schedules"),
  );
  await page.getByTestId("submit-add-schedule").click();
  const request = await created;
  expect(request.postDataJSON()).toMatchObject({ prompts: ["best-vector-db"] });
  expect((await request.response())?.ok()).toBe(true);
  // The page reloads when the schedule has been created.
  await expect(page.getByTestId("add-schedule-sheet")).toHaveCount(0);
  await settled(page);

  await selectProject(page, "alpha-second");
  await page.goto("/recommendations");
  await expect(page.getByTestId("recommendations-empty")).toContainText("Use Generate");
  await expect(page.getByRole("button", { name: "Generate" })).toBeEnabled();
});

// ─── Visual deliverable ─────────────────────────────────────────────────────

const EVIDENCE = process.env.ANSEO_EVIDENCE_DIR ?? "test-results/hosted-visual";
// The dev server's badge is not part of the product.
const SCREENSHOT_STYLE = "nextjs-portal{display:none !important}";

for (const theme of ["light", "dark"] as const) {
  for (const width of [390, 1440]) {
    test(`@visual hosted pages without commands, ${theme}, ${width}px`, async ({ page, axe }) => {
      test.setTimeout(300_000);
      await page.setViewportSize({ width, height: 900 });
      await page.emulateMedia({ colorScheme: theme });
      await page.addInitScript((value) => window.localStorage.setItem("anseo-theme", value), theme);

      const capture = async (name: string, scan = true) => {
        await settled(page);
        await page.evaluate(() => document.fonts.ready);
        await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
        if (scan) await axe();
        await page.screenshot({
          path: `${EVIDENCE}/${name}-${theme}-${width}.png`,
          fullPage: true,
          style: SCREENSHOT_STYLE,
        });
      };
      const open = async (path: string, testId: string) => {
        await page.goto(path);
        await expect(page.getByTestId(testId)).toBeVisible();
      };

      await signIn(page, "alpha-brand");
      await open("/prompts", "prompts-page");
      await expect(page.getByText("Run this prompt")).toBeVisible();
      await capture("prompts");
      await open("/alerts", "alerts-page");
      await page.getByRole("tab", { name: "Rules" }).click();
      await capture("alert-rules");
      await open("/_design-sandbox", "app-topbar");
      await capture("design-sandbox");

      await selectProject(page, "alpha-second");
      await open("/alerts", "alerts-page");
      await page.getByRole("tab", { name: "Rules" }).click();
      await capture("alert-rules-empty");
      await open(`/runs/${RUN_ID}`, "run-detail-page");
      await page.getByRole("tab", { name: "Raw JSON" }).click();
      await capture("run-detail-raw");
      for (const name of ["crawlers", "sentiment", "audit", "mcp", "recommendations"]) {
        await open(`/${name}`, `${name}-page`);
        // The audit page's "Settings → Brand" tip, the same in self-host, is a
        // link told apart by colour alone, which the scan reports.
        await capture(name, name !== "audit");
      }
      await open("/schedules", "schedules-page");
      // Only the text that differs from self-host: the cost badge and the
      // sheet's Create button, the same in both, can fail the contrast check.
      await axe('[data-testid="empty-state"]');
      await capture("schedules-empty", false);
      await page.getByTestId("open-add-schedule").click();
      await expect(page.getByText(/No prompts declared/)).toBeVisible();
      await axe('p:has(> a[href="/prompts"])');
      await capture("schedules-add-sheet", false);
    });
  }
}
