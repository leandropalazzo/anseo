import { expect, type Page, test } from "@playwright/test";

const SCREEN_DIR = process.env.SCREEN_DIR ?? "";
const PROVISIONING_ON = (process.env.ANSEO_SELF_SERVE_PROVISIONING ?? "").toLowerCase() === "on";

async function signIn(page: Page, user: string, destination = "/") {
  await page.goto(destination);
  const authorize = new URL(page.url());
  authorize.searchParams.set("test_user", user);
  await page.goto(authorize.toString());
}

async function stubTurnstile(page: Page, token: string | null) {
  await page.route("https://challenges.cloudflare.com/turnstile/v0/api.js*", (route) => {
    const body = `
      (function () {
        document.querySelectorAll('.cf-turnstile').forEach(function (el) {
          var input = el.querySelector('input[name="cf-turnstile-response"]');
          if (!input) {
            input = document.createElement('input');
            input.type = 'hidden';
            input.name = 'cf-turnstile-response';
            el.appendChild(input);
          }
          input.value = ${JSON.stringify(token ?? "")};
          el.setAttribute('data-ready', 'true');
        });
      })();
    `;
    return route.fulfill({ status: 200, contentType: "application/javascript", body });
  });
}

async function setTheme(page: Page, theme: "light" | "dark") {
  await page.emulateMedia({ colorScheme: theme });
  await page.evaluate((t) => {
    document.documentElement.dataset.theme = t;
    document.documentElement.classList.toggle("dark", t === "dark");
  }, theme);
}

test.describe("Story 66.6 no-workspace provisioning flow", () => {
  test("renders no-workspace page according to ANSEO_SELF_SERVE_PROVISIONING and completes flow when enabled", async ({
    page,
  }) => {
    await stubTurnstile(page, "invalid");
    await signIn(page, "stranger");

    // No automatic provisioning right after callback: lands on /no-workspace.
    await expect(page.getByTestId("no-workspace-page")).toBeVisible();
    await expect(page).toHaveURL(/\/no-workspace$/);

    if (!PROVISIONING_ON) {
      await expect(page.getByTestId("create-workspace-submit")).toHaveCount(0);
      await expect(page.getByTestId("turnstile-widget")).toHaveCount(0);
      if (SCREEN_DIR) {
        await setTheme(page, "light");
        await page.screenshot({ path: `${SCREEN_DIR}/no-workspace-disabled-light.png`, fullPage: true });
        await setTheme(page, "dark");
        await page.screenshot({ path: `${SCREEN_DIR}/no-workspace-disabled-dark.png`, fullPage: true });
      }
      return;
    }

    await expect(page.getByTestId("create-workspace-submit")).toBeVisible();
    await expect(page.getByTestId("turnstile-widget")).toHaveAttribute("data-ready", "true");

    if (SCREEN_DIR) {
      await setTheme(page, "light");
      await page.screenshot({ path: `${SCREEN_DIR}/no-workspace-enabled-light.png`, fullPage: true });
      await setTheme(page, "dark");
      await page.screenshot({ path: `${SCREEN_DIR}/no-workspace-enabled-dark.png`, fullPage: true });
    }

    // Invalid Turnstile token -> 403 challenge_failed, stays on /no-workspace.
    await page.getByTestId("workspace-name-input").fill("Acme Citation Intelligence");
    await page.getByTestId("create-workspace-submit").click();
    await expect(page.getByTestId("create-workspace-error")).toBeVisible();
    await expect(page).toHaveURL(/\/no-workspace$/);

    // Valid Turnstile token -> creates workspace and lands on Overview (/) with no /login loop.
    await page.unrouteAll();
    await stubTurnstile(page, "valid-turnstile-token");
    await page.reload();
    await expect(page.getByTestId("turnstile-widget")).toHaveAttribute("data-ready", "true");
    await page.getByTestId("workspace-name-input").fill("Acme Citation Intelligence");
    await page.getByTestId("create-workspace-submit").click();
    await expect(page).toHaveURL(/\/$/);
    await expect(page.getByTestId("account-menu")).toBeVisible();
  });
});
