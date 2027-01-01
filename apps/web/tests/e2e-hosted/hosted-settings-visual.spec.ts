// Story 66.7 screenshots for PM review: the three hosted settings screens for
// each role and plan state, at desktop and 390px, in dark and light. Each
// capture is also checked with Axe.
//
// Skipped unless asked for:
//
//   HOSTED_SETTINGS_CAPTURE=1 pnpm test:e2e:hosted hosted-settings-visual
//
// Files go to OUTPUT_DIR, or test-results/hosted-settings/ by default, named
// <screen>-<role>-<plan>[-with-keys][-confirm-removal]-<viewport>-<theme>.png.

import path from "node:path";

import AxeBuilder from "@axe-core/playwright";
import { expect, test } from "@playwright/test";

import {
  openSettings,
  resetSettings,
  seedKeys,
  setPlan,
  USERS,
  type Plan,
  type Section,
} from "./settings-support";

const CAPTURE = process.env.HOSTED_SETTINGS_CAPTURE === "1";
const OUTPUT_DIR = process.env.OUTPUT_DIR ?? path.resolve(__dirname, "../../test-results/hosted-settings");

const VIEWPORTS = {
  desktop: { width: 1440, height: 900 },
  "390px": { width: 390, height: 844 },
} as const;
const THEMES = ["dark", "light"] as const;

interface Shot {
  screen: Section;
  role: keyof typeof USERS;
  /** Org A's plan. `freeOwner` belongs to Org C, which is always Free. */
  plan: Plan;
  /** Store keys first, so the screen shows metadata. */
  seeded?: boolean;
  /** Visible once the screen has settled. */
  ready: string;
  /** Ask to remove the stored key, and capture the question before answering it. */
  confirmRemoval?: boolean;
}

const SHOTS: ReadonlyArray<Shot> = [
  // Billing: who can act, who can only read, and the Free plan's checkout.
  { screen: "billing", role: "owner", plan: "agency", ready: "hosted-billing" },
  { screen: "billing", role: "owner", plan: "enterprise", ready: "hosted-billing" },
  { screen: "billing", role: "owner", plan: "pro", ready: "hosted-billing" },
  { screen: "billing", role: "owner", plan: "starter", ready: "hosted-billing" },
  { screen: "billing", role: "freeOwner", plan: "free", ready: "hosted-billing" },
  { screen: "billing", role: "admin", plan: "agency", ready: "billing-read-only" },
  { screen: "billing", role: "billing", plan: "agency", ready: "hosted-billing" },

  // Project provider keys: each role on a plan with its own keys, then each plan without.
  { screen: "provider-keys", role: "owner", plan: "agency", seeded: true, ready: "provider-keys-list" },
  { screen: "provider-keys", role: "owner", plan: "agency", ready: "provider-keys-none" },
  // The removal question, which names the key and the project (round 2 audit).
  {
    screen: "provider-keys",
    role: "owner",
    plan: "agency",
    seeded: true,
    ready: "provider-keys-list",
    confirmRemoval: true,
  },
  { screen: "provider-keys", role: "owner", plan: "enterprise", seeded: true, ready: "provider-keys-list" },
  { screen: "provider-keys", role: "admin", plan: "agency", seeded: true, ready: "provider-keys-list" },
  { screen: "provider-keys", role: "operator", plan: "agency", seeded: true, ready: "provider-keys-list" },
  { screen: "provider-keys", role: "viewer", plan: "agency", seeded: true, ready: "provider-keys-read-only" },
  { screen: "provider-keys", role: "owner", plan: "free", ready: "provider-keys-managed" },
  { screen: "provider-keys", role: "owner", plan: "starter", ready: "provider-keys-managed" },
  { screen: "provider-keys", role: "owner", plan: "pro", ready: "provider-keys-managed" },
  { screen: "provider-keys", role: "viewer", plan: "pro", ready: "provider-keys-managed" },
  // Keys stored before a downgrade: listed, unused, and removable by role.
  { screen: "provider-keys", role: "owner", plan: "pro", seeded: true, ready: "provider-keys-unused" },
  { screen: "provider-keys", role: "operator", plan: "starter", seeded: true, ready: "provider-keys-unused" },
  { screen: "provider-keys", role: "viewer", plan: "free", seeded: true, ready: "provider-keys-read-only" },
  {
    screen: "provider-keys",
    role: "owner",
    plan: "pro",
    seeded: true,
    ready: "provider-keys-unused",
    confirmRemoval: true,
  },

  // Analytics model keys.
  { screen: "analytics-keys", role: "owner", plan: "agency", seeded: true, ready: "analytics-keys-metadata" },
  { screen: "analytics-keys", role: "owner", plan: "agency", ready: "analytics-keys-none" },
  { screen: "analytics-keys", role: "admin", plan: "enterprise", seeded: true, ready: "analytics-keys-metadata" },
  { screen: "analytics-keys", role: "operator", plan: "agency", seeded: true, ready: "analytics-keys-read-only" },
  { screen: "analytics-keys", role: "viewer", plan: "agency", seeded: true, ready: "analytics-keys-read-only" },
  { screen: "analytics-keys", role: "owner", plan: "free", ready: "analytics-keys-managed" },
  { screen: "analytics-keys", role: "owner", plan: "starter", ready: "analytics-keys-managed" },
  { screen: "analytics-keys", role: "owner", plan: "pro", ready: "analytics-keys-managed" },
  { screen: "analytics-keys", role: "viewer", plan: "pro", ready: "analytics-keys-managed" },
  // An endpoint stored before a downgrade: the API does not say so, and the text covers it.
  { screen: "analytics-keys", role: "owner", plan: "pro", seeded: true, ready: "analytics-keys-managed" },
  { screen: "analytics-keys", role: "viewer", plan: "pro", seeded: true, ready: "analytics-keys-managed" },
];

test.describe("hosted settings screenshots", () => {
  test.skip(!CAPTURE, "Set HOSTED_SETTINGS_CAPTURE=1 to capture the hosted settings screenshots.");
  test.describe.configure({ timeout: 180_000 });

  for (const shot of SHOTS) {
    for (const [viewportName, viewport] of Object.entries(VIEWPORTS)) {
      for (const theme of THEMES) {
        const name = [
          shot.screen,
          shot.role === "freeOwner" ? "owner" : shot.role,
          shot.plan,
          ...(shot.seeded ? ["with-keys"] : []),
          ...(shot.confirmRemoval ? ["confirm-removal"] : []),
          viewportName,
          theme,
        ].join("-");

        test(name, async ({ browser, baseURL }) => {
          await resetSettings();
          // Keys can only be stored on a plan that allows them.
          if (shot.seeded) await seedKeys(browser, baseURL as string);
          if (shot.role !== "freeOwner") await setPlan(shot.plan);

          const context = await browser.newContext({ baseURL, viewport });
          const page = await context.newPage();
          await page.addInitScript((chosen) => {
            try {
              window.localStorage.setItem("anseo-theme", chosen);
            } catch {
              /* the page falls back to dark */
            }
          }, theme);

          await openSettings(page, USERS[shot.role], shot.screen);
          await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
          await page.getByTestId(shot.ready).waitFor({ state: "visible" });
          if (shot.confirmRemoval) {
            await page.getByRole("button", { name: "Remove the Anthropic key" }).click();
            await expect(page.getByTestId("provider-keys-confirm-text")).toHaveText(
              /^Remove the Anthropic key from the project alpha-(brand|second)\?$/,
            );
            await expect(page.getByRole("button", { name: /^Confirm removal of the Anthropic key/ })).toBeVisible();
            // Nothing may run off the side of the page at this width.
            const overflow = await page.evaluate(
              () => document.documentElement.scrollWidth - document.documentElement.clientWidth,
            );
            expect(overflow).toBeLessThanOrEqual(0);
          }
          // The `next dev` indicator floats over the page and is not part of it.
          await page.addStyleTag({ content: "nextjs-portal { display: none !important; }" });
          // Let fonts finish painting.
          await page.waitForTimeout(400);

          await page.screenshot({ path: path.join(OUTPUT_DIR, `${name}.png`), fullPage: true });

          const results = await new AxeBuilder({ page })
            .withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa"])
            .include('[data-testid="settings-page"]')
            .analyze();
          expect(results.violations, JSON.stringify(results.violations, null, 2)).toEqual([]);
          await context.close();
        });
      }
    }
  }
});
