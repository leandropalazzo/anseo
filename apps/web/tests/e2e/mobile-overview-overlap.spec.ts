// Story 69.6 — no overlapping or clipped content and no page-level horizontal
// overflow on phones and small tablets.
//
// What is measured: every rendered text line (DOM Range rects) and every
// interactive control inside <main>. Two items must not intersect unless one
// contains the other, and no item may be cut off by an `overflow: hidden|clip`
// ancestor. Rects are cut to what is actually visible before comparing.
//
// Exclusions, each with its reason:
//   1. Ancestor/descendant pairs (a control and its own label, a link card and
//      the text in it): containment is the intended layout.
//   2. `aria-hidden` subtrees: decorative marks (hero and card accent bars,
//      status dots, provider logo glyphs, tab underline) that are meant to sit
//      on or beside other content.
//   3. Visually hidden text (`.sr-only`, boxes of 1px or less): not painted.
//   4. SVG internals: chart labels and marks are positioned by the chart's own
//      coordinates and scale with its viewBox. Legibility of scaled chart
//      labels is a chart design question, not a layout one.
//   5. <option> and <textarea> contents: painted by the control, which is
//      measured itself.
//   6. Clipping only: text ellipsized on purpose (`text-overflow: ellipsis`)
//      whose full value is in a `title` or `aria-label`.
//   7. Clipping only: content scrolled out of an `overflow: auto|scroll`
//      container on that axis is reachable by scrolling.
//   8. The sidebar and topbar are outside <main> and owned by another story.
// Boxes that touch or intersect by 1.5px or less are treated as not overlapping
// (sub-pixel rounding). Text rects are trimmed to their line height, because a
// font's content area can be taller than the line box it is laid out in.

import { mkdirSync, writeFileSync } from "node:fs";

import type { Page } from "@playwright/test";

import { expect, test } from "./fixtures";

const REPORT_DIR = "/tmp/69-6-pages";
const THEMES = ["light", "dark"] as const;
type Theme = (typeof THEMES)[number];

interface LayoutReport {
  scrollWidth: number;
  innerWidth: number;
  items: number;
  overlaps: string[];
  clipped: string[];
}

async function useTheme(page: Page, theme: Theme) {
  await page.addInitScript((t) => {
    window.localStorage.setItem("anseo-theme", t);
  }, theme);
}

async function settle(page: Page) {
  await page.evaluate(async () => {
    await document.fonts.ready;
    await new Promise<void>((done) => requestAnimationFrame(() => requestAnimationFrame(() => done())));
  });
}

async function measure(page: Page): Promise<LayoutReport> {
  return page.evaluate(() => {
    interface Box {
      left: number;
      top: number;
      right: number;
      bottom: number;
    }
    interface Item {
      node: Node;
      label: string;
      boxes: Box[];
    }
    const TOLERANCE = 1.5;
    const CONTROLS = "a[href], button, input:not([type=hidden]), select, textarea, summary, [role=switch]";
    const main = document.querySelector("main");
    if (!main) throw new Error("no <main> on this page");

    const clippedOut = new Set<string>();
    const items: Item[] = [];

    const excluded = (el: Element) => {
      if (el.closest("[aria-hidden='true'], svg, option, textarea, .sr-only")) return true;
      if (!el.checkVisibility({ opacityProperty: true, visibilityProperty: true })) return true;
      for (let a: Element | null = el; a && a !== main; a = a.parentElement) {
        const r = a.getBoundingClientRect();
        if (getComputedStyle(a).position === "absolute" && (r.width <= 1 || r.height <= 1)) return true;
      }
      return false;
    };

    const exposesFullText = (el: Element, text: string) => {
      const holder = el.closest("[title], [aria-label]");
      const full = `${holder?.getAttribute("title") ?? ""} ${holder?.getAttribute("aria-label") ?? ""}`;
      return full.toLowerCase().includes(text.trim().toLowerCase());
    };

    /** The visible part of `box`, recording it when an ancestor cuts it off. */
    const visiblePart = (box: Box, from: Element, label: string, text: string): Box | null => {
      // `seen` is what gets painted; `probe` is what still counts as cut off.
      const seen = { ...box };
      const probe = { ...box };
      let scrolledX = false;
      let scrolledY = false;
      for (let a: Element | null = from; a && a !== document.body; a = a.parentElement) {
        const style = getComputedStyle(a);
        const clipsX = style.overflowX !== "visible";
        const clipsY = style.overflowY !== "visible";
        if (!clipsX && !clipsY) continue;
        const r = a.getBoundingClientRect();
        if (clipsX) {
          if (style.overflowX === "auto" || style.overflowX === "scroll") {
            scrolledX = true;
            probe.left = Math.max(probe.left, r.left);
            probe.right = Math.min(probe.right, r.right);
          } else if (probe.left < r.left - 1 || probe.right > r.right + 1) {
            const ellipsized = !scrolledX && style.textOverflow === "ellipsis" && exposesFullText(a, text);
            if (!ellipsized) clippedOut.add(`${label} cut horizontally by <${a.tagName.toLowerCase()} class="${a.getAttribute("class") ?? ""}">`);
            probe.left = Math.max(probe.left, r.left);
            probe.right = Math.min(probe.right, r.right);
          }
          seen.left = Math.max(seen.left, r.left);
          seen.right = Math.min(seen.right, r.right);
        }
        if (clipsY) {
          if (style.overflowY === "auto" || style.overflowY === "scroll") {
            scrolledY = true;
            probe.top = Math.max(probe.top, r.top);
            probe.bottom = Math.min(probe.bottom, r.bottom);
          } else if (!scrolledY && (probe.top < r.top - 2 || probe.bottom > r.bottom + 2)) {
            clippedOut.add(`${label} cut vertically by <${a.tagName.toLowerCase()} class="${a.getAttribute("class") ?? ""}">`);
          }
          seen.top = Math.max(seen.top, r.top);
          seen.bottom = Math.min(seen.bottom, r.bottom);
        }
      }
      return seen.right - seen.left > 0 && seen.bottom - seen.top > 0 ? seen : null;
    };

    const toLineHeight = (r: DOMRect, el: Element): Box => {
      const line = Number.parseFloat(getComputedStyle(el).lineHeight);
      const trim = Number.isFinite(line) && line < r.height ? (r.height - line) / 2 : 0;
      return { left: r.left, right: r.right, top: r.top + trim, bottom: r.bottom - trim };
    };

    const add = (node: Node, el: Element, label: string, text: string, raw: Box[]) => {
      const boxes = raw.flatMap((b) => visiblePart(b, el, label, text) ?? []);
      if (boxes.length > 0) items.push({ node, label, boxes });
    };

    const walker = document.createTreeWalker(main, NodeFilter.SHOW_TEXT);
    for (let node = walker.nextNode(); node; node = walker.nextNode()) {
      const text = node.textContent ?? "";
      const el = node.parentElement;
      if (!el || !text.trim() || excluded(el)) continue;
      const range = document.createRange();
      range.selectNodeContents(node);
      const rects = [...range.getClientRects()].filter((r) => r.width > 1 && r.height > 1);
      add(node, el, `text "${text.trim().slice(0, 60)}"`, text, rects.map((r) => toLineHeight(r, el)));
    }

    for (const el of main.querySelectorAll(CONTROLS)) {
      if (el.closest("[aria-hidden='true'], svg, .sr-only")) continue;
      if (!el.checkVisibility({ opacityProperty: true, visibilityProperty: true })) continue;
      const inline = getComputedStyle(el).display === "inline";
      const rects = [...el.getClientRects()].filter((r) => r.width > 1 && r.height > 1);
      const name = (el.getAttribute("aria-label") ?? el.textContent ?? "").trim().slice(0, 60);
      add(
        el,
        el,
        `<${el.tagName.toLowerCase()}> "${name}"`,
        el.textContent ?? "",
        rects.map((r) => (inline ? toLineHeight(r, el) : r)),
      );
    }

    const overlaps = new Set<string>();
    for (let i = 0; i < items.length; i++) {
      for (let j = i + 1; j < items.length; j++) {
        const a = items[i];
        const b = items[j];
        if (a.node.contains(b.node) || b.node.contains(a.node)) continue;
        const hit = a.boxes.some((p) =>
          b.boxes.some(
            (q) =>
              Math.min(p.right, q.right) - Math.max(p.left, q.left) > TOLERANCE &&
              Math.min(p.bottom, q.bottom) - Math.max(p.top, q.top) > TOLERANCE,
          ),
        );
        if (hit) overlaps.add(`${a.label} overlaps ${b.label}`);
      }
    }

    return {
      scrollWidth: document.documentElement.scrollWidth,
      innerWidth: window.innerWidth,
      items: items.length,
      overlaps: [...overlaps],
      clipped: [...clippedOut],
    };
  });
}

/** Measure, record the result under REPORT_DIR, then assert it is clean. */
async function expectCleanLayout(page: Page, name: string, theme: Theme, width: number) {
  // Wait for the shell: a dev-server recompile can briefly serve a page without <main>.
  await expect(page.locator("main")).toBeVisible();
  await settle(page);
  await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
  const report = await measure(page);
  const passed =
    report.scrollWidth <= report.innerWidth && report.overlaps.length === 0 && report.clipped.length === 0;
  mkdirSync(REPORT_DIR, { recursive: true });
  writeFileSync(
    `${REPORT_DIR}/${name}-${theme}-${width}.json`,
    JSON.stringify({ page: name, theme, width, passed, ...report }, null, 2),
  );
  console.log(
    `[69.6] ${name} ${theme} ${width}: ${passed ? "pass" : "FAIL"} (${report.overlaps.length} overlaps, ${report.clipped.length} clipped, scrollWidth ${report.scrollWidth})`,
  );
  expect(report.items, "the page rendered measurable content").toBeGreaterThan(3);
  expect.soft(report.scrollWidth, "no horizontal page overflow").toBeLessThanOrEqual(report.innerWidth);
  expect.soft(report.overlaps, "no unrelated elements overlap").toEqual([]);
  expect.soft(report.clipped, "nothing is clipped").toEqual([]);
}

/**
 * SVG boxes are excluded from the generic clipping check, so check the KPI
 * sparklines directly: each svg must lie inside its StatTile's content box.
 */
async function expectSparklinesInsideTiles(page: Page) {
  const tiles = page.getByTestId("stat-tile-sparkline");
  await expect(tiles).toHaveCount(4);
  for (let i = 0; i < 4; i++) {
    const svg = tiles.nth(i).locator("svg").first();
    await expect(svg).toBeVisible();
    const fits = await svg.evaluate((el) => {
      const tile = el.closest("[data-testid=stat-tile-sparkline]")!.parentElement!.closest("div.relative") ?? el.parentElement!;
      const s = el.getBoundingClientRect();
      const t = tile.getBoundingClientRect();
      const cs = getComputedStyle(tile);
      const right = t.right - Number.parseFloat(cs.borderRightWidth) - Number.parseFloat(cs.paddingRight);
      const left = t.left + Number.parseFloat(cs.borderLeftWidth) + Number.parseFloat(cs.paddingLeft);
      return { ok: s.right <= right + 1 && s.left >= left - 1, svg: [s.left, s.right], tile: [left, right] };
    });
    expect(fits.ok, `sparkline ${i} inside its tile: ${JSON.stringify(fits)}`).toBe(true);
  }
}

/**
 * Load Overview and wait until every card has rendered its data. Uses only
 * hooks that predate this story, so that running the narrow-screen tests
 * against the base fails on the layout measurements and not on a missing id.
 */
async function openOverview(page: Page) {
  await page.goto("/");
  await expect(page.getByTestId("overview-page")).toBeVisible();
  await expect(page.getByText("prompt:best crm software").first()).toBeVisible();
  await expect(page.getByTestId("stat-tile-sparkline")).toHaveCount(4);
  await expect(page.getByTestId("top-recs-list")).toBeVisible();
  await expect(page.getByTestId("tag-row-crm")).toBeVisible();
  await expect(page.getByText("CLI ⇄ Web ⇄ MCP")).toBeVisible();
  await expect(page.getByText("provider_rate_limited").first()).toBeVisible();
  // Every Overview card must have rendered its data, so an empty state cannot pass.
  // Attached rather than visible: on the base the provider name is clipped to zero width.
  await expect(page.getByText("OpenAI", { exact: true }).first()).toBeAttached();
  await expect(page.getByText("example.com", { exact: true }).first()).toBeAttached();
  await expect(page.getByText("Competitor share of voice").first()).toBeVisible();
  // The card title renders even for the "No tracked brands" empty state, so
  // also require a seeded competitor row inside that card.
  const competitorCard = page
    .locator("section, div")
    .filter({ has: page.getByText("Competitor share of voice", { exact: true }) })
    .filter({ hasText: "Acme" })
    .last();
  await expect(competitorCard.getByText("Acme", { exact: true }).first()).toBeAttached();
}

test.describe("AC1/AC2 Overview on narrow screens", () => {
  for (const width of [320, 375, 768]) {
    for (const theme of THEMES) {
      test(`overview ${theme} ${width}px has no overlap, clipping or overflow`, async ({ page }) => {
        test.setTimeout(90_000);
        await page.setViewportSize({ width, height: 900 });
        await useTheme(page, theme);
        await openOverview(page);
        await expectCleanLayout(page, "overview", theme, width);
        await expectSparklinesInsideTiles(page);
      });
    }
  }
});

test.describe("AC1 Overview desktop layout is unchanged", () => {
  for (const theme of THEMES) {
    test(`overview ${theme} 1440px keeps its column counts`, async ({ page }) => {
      await page.setViewportSize({ width: 1440, height: 900 });
      await useTheme(page, theme);
      await openOverview(page);
      await settle(page);

      const columns = (testId: string) =>
        page
          .getByTestId(testId)
          .first()
          .evaluate((el) => getComputedStyle(el).gridTemplateColumns.split(" ").length);
      expect(await columns("kpi-grid")).toBe(4);
      expect(await columns("overview-providers-row")).toBe(2);
      expect(await columns("overview-citations-row")).toBe(2);
      expect(await columns("parity-grid")).toBe(3);
      expect(await columns("anomaly-row")).toBe(4);
      expect(await columns("tag-summary-header")).toBe(5);
      expect(await columns("tag-row-crm")).toBe(5);

      const sparkline = await page.getByTestId("stat-tile-sparkline").first().locator("svg").boundingBox();
      expect(sparkline?.width).toBe(140);
    });
  }
});

interface PageCase {
  name: string;
  path: string;
  ready: (page: Page) => Promise<void>;
}

const visible = (testId: string) => async (page: Page) => {
  await expect(page.getByTestId(testId).first()).toBeVisible();
};

const OTHER_PAGES: ReadonlyArray<PageCase> = [
  {
    name: "prompts",
    path: "/prompts",
    ready: async (page) => {
      await expect(page.getByTestId("prompt-row-best-vector-db")).toBeVisible();
      // The generator controls come from a separate /api/setup/status fetch.
      await expect(page.getByTestId("suggest-provider")).toBeVisible();
      await expect(page.getByTestId("suggest-prompts")).toBeVisible();
    },
  },
  { name: "runs", path: "/runs", ready: visible("runs-table") },
  { name: "run-detail", path: "/runs/01JRUN000000000000000FAIL1", ready: visible("run-detail-page") },
  { name: "visibility", path: "/visibility", ready: visible("visibility-page") },
  { name: "citations", path: "/citations", ready: visible("citations-page") },
  { name: "competitors", path: "/competitors", ready: visible("competitors-page") },
  { name: "recommendations", path: "/recommendations", ready: visible("recommendations-list") },
  { name: "schedules", path: "/schedules", ready: visible("schedules-list") },
  { name: "alerts", path: "/alerts", ready: visible("alerts-page") },
  { name: "analytics", path: "/analytics", ready: visible("funnel-chart") },
  { name: "audit", path: "/audit", ready: visible("audit-page") },
  {
    name: "settings",
    path: "/settings",
    ready: async (page) => {
      await expect(page.getByTestId("projects-list").getByRole("button", { name: "Archive" }).first()).toBeVisible();
    },
  },
  { name: "dashboards", path: "/app/dashboards", ready: visible("dashboard-card") },
];

test.describe("AC3 other main pages at 375px", () => {
  for (const theme of THEMES) {
    for (const target of OTHER_PAGES) {
      test(`${target.name} ${theme} 375px`, async ({ page, request }) => {
        test.setTimeout(90_000);
        if (target.name === "dashboards") {
          // The library needs at least one card; the mock starts empty.
          const created = await request.post("/api/dashboards", {
            data: { name: `Layout check library ${theme}`, template_id: "executive_overview" },
          });
          expect(created.status()).toBe(201);
        }
        await page.setViewportSize({ width: 375, height: 900 });
        await useTheme(page, theme);
        await page.goto(target.path);
        await target.ready(page);
        await expectCleanLayout(page, target.name, theme, 375);
      });
    }

    test(`dashboard view ${theme} 375px`, async ({ page, request }) => {
      test.setTimeout(90_000);
      const created = await request.post("/api/dashboards", {
        data: { name: `Layout check view ${theme}`, template_id: "executive_overview" },
      });
      expect(created.status()).toBe(201);
      const { id } = (await created.json()) as { id: string };
      await page.setViewportSize({ width: 375, height: 900 });
      await useTheme(page, theme);
      await page.goto(`/app/dashboards/${id}`);
      await expect(page.getByTestId("widget-card")).toHaveCount(5);
      await expect(page.getByText("Loading widget…")).toHaveCount(0);
      await expectCleanLayout(page, "dashboard-view", theme, 375);
    });
  }
});

interface ExtraView {
  name: string;
  path: string;
  open: (page: Page) => Promise<void>;
  /** Waits until this view has rendered its data, so a loading state cannot pass. */
  ready: (page: Page) => Promise<void>;
}

const clickTab = (role: "tab" | "radio", name: RegExp) => async (page: Page) => {
  const tab = page.getByRole(role, { name }).first();
  await tab.click();
  if (role === "tab") await expect(tab).toHaveAttribute("aria-selected", "true");
  else await expect(tab).toBeChecked();
};

const visibleText = (text: string | RegExp) => async (page: Page) => {
  await expect(page.getByText(text).first()).toBeVisible();
};
const noop = async () => {};

const clickSettings = (id: string) => async (page: Page) => {
  await page.getByTestId(`settings-section-${id}`).click();
  // The active section is marked only by its accent left border. Waiting for it
  // proves the click switched sections instead of measuring the default one.
  await expect(page.getByTestId(`settings-section-${id}`)).toHaveCSS("border-left-color", /^(?!rgba\(0, 0, 0, 0\))/);
};

const RUN = "/runs/01JRUN000000000000000FAIL1";
const runDetailReady = visible("run-detail-page");
const EXTRA_VIEWS: ReadonlyArray<ExtraView> = [
  { name: "run-detail-mentions", path: RUN, open: clickTab("tab", /^mentions/i), ready: runDetailReady },
  { name: "run-detail-citations", path: RUN, open: clickTab("tab", /^citations/i), ready: runDetailReady },
  { name: "run-detail-raw", path: RUN, open: clickTab("tab", /^raw json/i), ready: runDetailReady },
  { name: "run-detail-provenance", path: RUN, open: clickTab("tab", /^provenance/i), ready: runDetailReady },
  { name: "alerts-rules", path: "/alerts", open: clickTab("tab", /^rules/i), ready: visible("alerts-page") },
  { name: "citations-network", path: "/citations", open: clickTab("radio", /^network/i), ready: visible("citations-page") },
  { name: "citations-by-domain", path: "/citations", open: clickTab("radio", /^by domain/i), ready: visible("citations-page") },
  { name: "visibility-overall", path: "/visibility", open: clickTab("radio", /^overall/i), ready: visible("visibility-page") },
  {
    name: "settings-providers",
    path: "/settings",
    open: clickSettings("providers"),
    // ProvidersSection renders nothing until /api/setup/status returns.
    ready: async (page) => {
      await expect(page.getByTestId("api-keys-table")).toBeVisible();
      await expect(page.getByTestId("provider-row-openai")).toBeVisible();
    },
  },
  {
    name: "settings-brand",
    path: "/settings",
    open: clickSettings("brand"),
    // BrandSection shows "Loading…" until /api/setup/brand returns, and the
    // AI-suggestion controls come from a separate /api/setup/status fetch.
    ready: async (page) => {
      await expect(page.getByTestId("brand-name-input")).toBeVisible();
      await expect(page.getByTestId("competitor-name-0")).toBeVisible();
      await expect(page.getByTestId("suggest-provider")).toBeVisible();
      await expect(page.getByTestId("suggest-competitors")).toBeVisible();
    },
  },
  { name: "settings-privacy", path: "/settings", open: clickSettings("privacy"), ready: visible("brand-visibility-toggle") },
  {
    name: "settings-deploy",
    path: "/settings",
    open: clickSettings("deploy"),
    // Service rows show "…" until /api/serve/status returns.
    ready: async (page) => {
      const health = page.getByTestId("cluster-health");
      await expect(health).toBeVisible();
      await expect(health.getByText("…")).toHaveCount(0);
    },
  },
  { name: "settings-extractors", path: "/settings", open: clickSettings("extract"), ready: visibleText("how we parse provider responses") },
  { name: "settings-team", path: "/settings", open: clickSettings("team"), ready: visibleText("Team & roles") },
  { name: "settings-billing", path: "/settings", open: clickSettings("billing"), ready: visibleText("self-hosted · MIT") },
  { name: "setup", path: "/setup", open: noop, ready: visible("api-keys-table") },
];

test.describe("AC3 other tabs, settings sections and Setup at 375px", () => {
  for (const theme of THEMES) {
    for (const view of EXTRA_VIEWS) {
      test(`${view.name} ${theme} 375px`, async ({ page }) => {
        test.setTimeout(90_000);
        await page.setViewportSize({ width: 375, height: 900 });
        await useTheme(page, theme);
        const response = await page.goto(view.path);
        expect(response?.status(), `${view.path} responds`).toBeLessThan(400);
        await expect(page.locator("main")).toBeVisible();
        await view.open(page);
        await view.ready(page);
        await expectCleanLayout(page, view.name, theme, 375);
      });
    }
  }
});
