import type { Page } from "@playwright/test";

import { expect, test } from "../e2e/fixtures";

const SCREEN_DIR = process.env.SCREEN_DIR ?? "";
const PROVISIONING_ON = (process.env.ANSEO_SELF_SERVE_PROVISIONING ?? "") === "on";

async function signIn(page: Page, user: string, destination = "/") {
  await page.goto(destination);
  const authorize = new URL(page.url());
  authorize.searchParams.set("test_user", user);
  await page.goto(authorize.toString());
}

/**
 * Stands in for Cloudflare's script. Each widget gets a hidden response input.
 * `window.turnstile.reset()` issues a fresh token, as the real widget does, so
 * the retry after a failure can be exercised without reloading the page.
 */
async function stubTurnstile(page: Page, token: string | null) {
  await page.route("https://challenges.cloudflare.com/turnstile/v0/api.js*", (route) => {
    const body = [
      "(function () {",
      "  var next = " + JSON.stringify(token ?? "") + ";",
      "  var resets = 0;",
      "  function fill(value) {",
      "    document.querySelectorAll('.cf-turnstile').forEach(function (el) {",
      "      var input = el.querySelector('input[name=\"cf-turnstile-response\"]');",
      "      if (!input) {",
      "        input = document.createElement('input');",
      "        input.type = 'hidden';",
      "        input.name = 'cf-turnstile-response';",
      "        el.appendChild(input);",
      "      }",
      "      input.value = value;",
      "      if (!el.querySelector('[data-stub-label]')) { var s = document.createElement('span'); s.setAttribute('data-stub-label', 'true'); s.textContent = 'Turnstile check (stub)'; el.appendChild(s); }",
      "      el.setAttribute('data-ready', 'true');",
      "    });",
      "  }",
      "  window.turnstile = {",
      "    reset: function () {",
      "      resets += 1;",
      "      document.documentElement.setAttribute('data-turnstile-resets', String(resets));",
      "      fill(window.__nextTurnstileToken !== undefined ? window.__nextTurnstileToken : next);",
      "    }",
      "  };",
      "  fill(next);",
      "})();",
    ].join("\n");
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

async function screens(page: Page, name: string) {
  for (const theme of ["light", "dark"] as const) {
    await setTheme(page, theme);
    if (SCREEN_DIR) {
      await page.screenshot({ path: SCREEN_DIR + "/no-workspace-" + name + "-" + theme + ".png", fullPage: true });
    }
  }
  await setTheme(page, "light");
}

test.describe("Story 66.6 no-workspace provisioning flow", () => {
  test("renders no-workspace page according to ANSEO_SELF_SERVE_PROVISIONING and completes flow when enabled", async ({
    page,
    axe,
  }) => {
    await stubTurnstile(page, "invalid");
    await signIn(page, "stranger");

    // No automatic provisioning right after callback: lands on /no-workspace.
    await expect(page.getByTestId("no-workspace-page")).toBeVisible();
    await expect(page).toHaveURL(/\/no-workspace$/);

    if (!PROVISIONING_ON) {
      await expect(page.getByTestId("create-workspace-submit")).toHaveCount(0);
      await expect(page.getByTestId("turnstile-widget")).toHaveCount(0);
      await screens(page, "disabled");
      await setTheme(page, "dark");
      await axe();
      await setTheme(page, "light");
      await axe();
      return;
    }

    await expect(page.getByTestId("create-workspace-submit")).toBeVisible();
    await expect(page.getByTestId("turnstile-widget")).toHaveAttribute("data-ready", "true");
    await screens(page, "enabled");
    await axe();
    await setTheme(page, "dark");
    await axe();
    await setTheme(page, "light");

    // Invalid Turnstile token -> 403 challenge_failed, stays on /no-workspace.
    await page.getByTestId("workspace-name-input").fill("Acme Citation Intelligence");
    await page.getByTestId("create-workspace-submit").click();
    await expect(page.getByTestId("create-workspace-error")).toBeVisible();
    await expect(page).toHaveURL(/\/no-workspace$/);
    await axe();

    // The failed attempt reset the widget, so a retry sends a fresh token
    // without reloading the page.
    await expect(page.locator("html")).toHaveAttribute("data-turnstile-resets", "1");
    await page.evaluate(() => {
      (window as unknown as { __nextTurnstileToken: string }).__nextTurnstileToken = "valid-turnstile-token";
    });
    await page.evaluate(() => window.turnstile?.reset());
    await expect(page.locator('input[name="cf-turnstile-response"]')).toHaveValue("valid-turnstile-token");

    await page.getByTestId("create-workspace-submit").click();
    await expect(page).toHaveURL(/\/$/);
    await expect(page.getByTestId("account-menu")).toBeVisible();
  });
});
