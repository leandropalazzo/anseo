// Story 66.2 walkthrough: hosted sign-in, sign-up, organizations, the signed-in
// product and sign-out, against the local mock stack.

import type { Page } from "@playwright/test";

import { expect, test } from "../e2e/fixtures";

/** Stands in for Cloudflare's script: adds the response field a widget would. */
async function stubTurnstile(page: Page, token: string | null) {
  await page.route("https://challenges.cloudflare.com/turnstile/v0/api.js*", (route) =>
    route.fulfill({
      contentType: "application/javascript",
      body: `for (const el of document.querySelectorAll('.cf-turnstile')) {
        el.textContent = 'Turnstile test widget';
        ${token ? `const input = document.createElement('input'); input.type = 'hidden'; input.name = 'cf-turnstile-response'; input.value = ${JSON.stringify(token)}; el.appendChild(input);` : ""}
        el.dataset.ready = 'true';
      }`,
    }),
  );
}

async function signIn(page: Page, user: string, path = "/") {
  await page.goto(path);
  await page.getByRole("link", { name: `Continue as ${user}`, exact: true }).click();
}

const sessionCookie = async (page: Page) =>
  (await page.context().cookies()).find((cookie) => cookie.name === "wos-session");

test("a signed-out visit goes to AuthKit and comes back to the page asked for", async ({ page }) => {
  const leaked: string[] = [];
  page.on("request", (request) => {
    const headers = request.headers();
    if (headers.authorization || headers["x-anseo-api-key"]) leaked.push(request.url());
  });

  await page.goto("/runs");
  await expect(page.getByRole("heading", { name: "Mock AuthKit sign-in" })).toBeVisible();
  await page.getByRole("link", { name: "Continue as alice", exact: true }).click();
  await expect(page).toHaveURL(/\/runs$/);

  const cookie = await sessionCookie(page);
  expect(cookie?.httpOnly).toBe(true);
  expect(cookie?.sameSite).toBe("Lax");
  expect(await page.evaluate(() => document.cookie)).not.toContain("wos-session");
  expect(leaked).toEqual([]);
});

test("sign-out ends the session and protected pages ask to sign in again", async ({ page }) => {
  await signIn(page, "alice");
  await page.getByTestId("sign-out").click();
  await expect(page.getByRole("heading", { name: "Mock AuthKit sign-in" })).toBeVisible();
  expect(await sessionCookie(page)).toBeUndefined();
  await page.goto("/settings");
  await expect(page.getByRole("heading", { name: "Mock AuthKit sign-in" })).toBeVisible();
});

test("GET /logout does not end the session", async ({ page }) => {
  await signIn(page, "alice");
  await expect(page.getByTestId("account-menu")).toBeVisible();
  const response = await page.goto("/logout");
  expect(response?.status()).toBe(405);
  expect(await sessionCookie(page)).toBeDefined();
});

test("a user with two organizations chooses one and sees only its projects", async ({ page }) => {
  await signIn(page, "multi", "/runs?tab=failed");
  await expect(page.getByTestId("select-organization-page")).toBeVisible();
  await page.getByRole("button", { name: "Org B" }).click();
  await page.getByRole("link", { name: "Continue as multi", exact: true }).click();
  await expect(page.getByTestId("account-menu")).toBeVisible();
  await expect(page).toHaveURL(/\/runs\?tab=failed$/);
  const listed = await page.evaluate(async () => (await fetch("/api/projects")).text());
  expect(listed).toContain("beta-brand");
  expect(listed).not.toContain("alpha");
});

test("an identity with no workspace lands on one page without looping", async ({ page }) => {
  const visits: string[] = [];
  page.on("framenavigated", (frame) => {
    if (frame === page.mainFrame()) visits.push(new URL(frame.url()).pathname);
  });
  await signIn(page, "stranger");
  await expect(page.getByTestId("no-workspace-page")).toContainText("stranger@example.test");
  expect(visits.filter((path) => path === "/no-workspace")).toHaveLength(1);
  await page.goto("/login");
  await expect(page.getByTestId("no-workspace-page")).toBeVisible();
});

test("self-host screens are unavailable and not offered", async ({ page }) => {
  await signIn(page, "alice", "/analytics");
  await expect(page.getByTestId("not-available")).toBeVisible();
  await expect(page.getByTestId("account-menu")).toBeVisible();
  for (const closed of ["/analytics", "/setup", "/marketplace"]) {
    await expect(page.locator(`a[href="${closed}"]`)).toHaveCount(0);
  }
});

test("sign-up continues only after the Turnstile check passes", async ({ page }) => {
  await stubTurnstile(page, null);
  await page.goto("/signup");
  await expect(page.getByTestId("turnstile-widget")).toHaveAttribute("data-ready", "true");
  await page.getByTestId("signup-continue").click();
  await expect(page.getByTestId("signup-error")).toBeVisible();

  await page.unrouteAll();
  await stubTurnstile(page, `valid-${Date.now()}`);
  await page.goto("/signup");
  await expect(page.getByTestId("turnstile-widget")).toHaveAttribute("data-ready", "true");
  await page.getByTestId("signup-continue").click();
  await expect(page.getByRole("heading", { name: "Mock AuthKit sign-up" })).toBeVisible();
});

test("parallel requests on an expired session keep the user signed in", async ({ page }) => {
  await page.goto("/");
  // `brief` is not listed: its tokens last seconds.
  const authorize = new URL(page.url());
  authorize.searchParams.set("test_user", "brief");
  await page.goto(authorize.toString());
  await expect(page.getByTestId("account-menu")).toBeVisible();
  const before = (await sessionCookie(page))?.value;

  // Past the token's expiry: every request below needs the one refresh.
  await page.waitForTimeout(4_000);
  const statuses = await page.evaluate(() =>
    Promise.all(
      ["/api/projects", "/api/prompts", "/api/projects/select", "/api/serve/status", "/api/projects"].map(
        async (path) => (await fetch(path)).status,
      ),
    ),
  );
  expect(statuses).toEqual([200, 200, 200, 200, 200]);
  const after = (await sessionCookie(page))?.value;
  expect(after).toBeTruthy();
  expect(after).not.toBe(before);
});

test("a hosted body too large to forward is refused, not cut off", async ({ page }) => {
  await signIn(page, "alice");
  await expect(page.getByTestId("account-menu")).toBeVisible();
  const status = await page.evaluate(async () => {
    const response = await fetch("/api/prompts", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ name: "big", text: "x".repeat(11 * 1024 * 1024) }),
    });
    return response.status;
  });
  expect(status).toBe(413);
});

test("a share link reads the same signed in or out and uses no session", async ({ page, browser }) => {
  await signIn(page, "alice");
  await expect(page.getByTestId("account-menu")).toBeVisible();
  const url = await page.evaluate(async () => {
    const post = async (path: string, body: unknown) =>
      (await fetch(path, { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(body) })).json();
    const dashboard = await post("/api/dashboards", { name: `Shared ${Date.now()}`, template_id: "executive_overview" });
    const link = await post(`/api/dashboards/${dashboard.id}/share-links`, {});
    return `/shared/dashboards/${link.token}`;
  });

  await page.goto(url);
  await expect(page.getByTestId("account-menu")).toHaveCount(0);
  const rendered = async (reader: Page) => {
    const shared = reader.getByTestId("shared-dashboard-page");
    await expect(shared).toBeVisible();
    await expect(shared.getByText("Loading dashboard…")).toHaveCount(0);
    await reader.waitForLoadState("networkidle");
    return shared.innerText();
  };
  const signedInPage = await rendered(page);

  const anonymous = await browser.newContext();
  const reader = await anonymous.newPage();
  await reader.goto(new URL(url, page.url()).toString());
  await expect(reader).toHaveURL(new RegExp(`${url}$`));
  expect(await rendered(reader)).toBe(signedInPage);
  expect(await anonymous.cookies()).toEqual([]);

  // The same request from both visitors: status, body and headers.
  const data = url.replace("/shared/", "/api/shared/");
  const read = async (from: Page) => {
    const response = await from.request.get(data);
    // Only the clock and the connection may differ.
    const headers = response.headers();
    for (const name of ["date", "connection", "keep-alive"]) delete headers[name];
    // The data mock stamps each answer with the time it was asked.
    const body = (await response.text()).replace(/"executed_at":"[^"]*"/g, '"executed_at":"*"');
    return { status: response.status(), headers, body };
  };
  const signedIn = await read(page);
  expect(signedIn.status).toBe(200);
  expect(signedIn.headers["set-cookie"]).toBeUndefined();
  expect(signedIn.headers["cache-control"]).toContain("no-store");
  expect(signedIn.headers["x-robots-tag"]).toContain("noindex");
  expect(signedIn.headers["referrer-policy"]).toBe("no-referrer");
  expect(await read(reader)).toEqual(signedIn);
  expect(await anonymous.cookies()).toEqual([]);
  await anonymous.close();
});

// ─── Visual deliverable ─────────────────────────────────────────────────────

const EVIDENCE = process.env.ANSEO_EVIDENCE_DIR ?? "test-results/hosted-visual";
// The dev server's badge is not part of the product.
const SCREENSHOT_STYLE = "nextjs-portal{display:none !important}";

for (const theme of ["light", "dark"] as const) {
  for (const width of [375, 1440]) {
    test(`@visual hosted screens, ${theme}, ${width}px`, async ({ page, axe }) => {
      await page.setViewportSize({ width, height: 900 });
      await page.emulateMedia({ colorScheme: theme });
      await page.addInitScript((value) => window.localStorage.setItem("anseo-theme", value), theme);
      await stubTurnstile(page, null);

      const capture = async (name: string, scan = true) => {
        await page.evaluate(() => document.fonts.ready);
        if (scan) {
          await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
          await axe();
        }
        await page.screenshot({
          path: `${EVIDENCE}/${name}-${theme}-${width}.png`,
          fullPage: true,
          style: SCREENSHOT_STYLE,
        });
      };

      await page.goto("/");
      await expect(page.getByRole("heading", { name: "Mock AuthKit sign-in" })).toBeVisible();
      // The stand-in for WorkOS's page is not ours to scan.
      await capture("01-sign-in-redirect", false);

      await page.goto("/signup");
      await expect(page.getByTestId("turnstile-widget")).toHaveAttribute("data-ready", "true");
      await capture("02-signup-turnstile");

      await page.goto("/sign-in-again");
      await expect(page.getByTestId("sign-in-again-page")).toBeVisible();
      await capture("09-sign-in-again");

      await signIn(page, "multi");
      await expect(page.getByTestId("select-organization-page")).toBeVisible();
      await capture("03-organization-selection");
      await page.context().clearCookies();

      await signIn(page, "alice");
      await expect(page.getByTestId("overview-page")).toBeVisible();
      await expect(page.getByTestId("overview-page")).toContainText("Northwind");
      // Neither the data mock's own brand nor a self-host CLI command.
      await expect(page.getByTestId("overview-page")).not.toContainText(/anseo/i);
      await expect(page.getByTestId("overview-page")).not.toContainText("CLI");
      await capture("04-signed-in-citation-intelligence");

      await page.goto("/analytics");
      await expect(page.getByTestId("not-available")).toBeVisible();
      await capture("06-unavailable-analytics");

      await page.goto("/");
      if (width < 768) await page.getByTestId("mobile-nav").locator("summary").click();
      const signOut = page.getByTestId("sign-out").filter({ visible: true });
      await expect(signOut).toBeVisible();
      await expect(page.getByText("Loading…").filter({ visible: true })).toHaveCount(0);
      await axe();
      await page.screenshot({
        path: `${EVIDENCE}/07-logout-menu-${theme}-${width}.png`,
        style: SCREENSHOT_STYLE,
      });
      await signOut.click();
      await expect(page.getByRole("heading", { name: "Mock AuthKit sign-in" })).toBeVisible();
      // Where signing out actually lands: the protected page it returns to asks
      // for sign-in again, on the stand-in for WorkOS's page.
      await capture("08-after-logout", false);

      await signIn(page, "stranger");
      await expect(page.getByTestId("no-workspace-page")).toContainText("stranger@example.test");
      await capture("05-no-workspace");
    });
  }
}
