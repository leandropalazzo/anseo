// Story 66.2 (PM ruling 15): a screen hosted mode does not offer has no menu
// entry, no link from an offered screen, no public access and a guard of its own.

import { readdirSync, readFileSync, statSync } from "node:fs";
import path from "node:path";

import { afterEach, describe, expect, it, vi } from "vitest";

import { isHostedUnavailable, isPublicPath } from "@/lib/auth/paths";
import { NAV_GROUPS, visibleNavGroups } from "@/components/shell/sidebar";

const ROOT = path.resolve(__dirname, "../..");

const sources = (directory: string): string[] =>
  readdirSync(path.join(ROOT, directory)).flatMap((name) => {
    const relative = `${directory}/${name}`;
    if (statSync(path.join(ROOT, relative)).isDirectory()) return sources(relative);
    return /\.tsx?$/.test(name) ? [relative] : [];
  });

const read = (file: string) => readFileSync(path.join(ROOT, file), "utf8");

/** The URL a `page.tsx` serves. */
const route = (file: string) =>
  `/${file
    .replace(/^app\/?/, "")
    .replace(/\/?page\.tsx$/, "")
    .split("/")
    .filter((segment) => segment && !segment.startsWith("("))
    .map((segment) => segment.replace(/^\[.+\]$/, "sample"))
    .join("/")}`;

const CLOSED_PAGES = sources("app")
  .filter((file) => file.endsWith("/page.tsx"))
  .filter((file) => isHostedUnavailable(route(file)));

afterEach(() => vi.unstubAllEnvs());

describe("screens hosted mode does not offer", () => {
  it("include setup", () => {
    expect(CLOSED_PAGES.map(route)).toEqual(expect.arrayContaining(["/setup", "/setup/clickhouse/connect"]));
  });

  it.each(CLOSED_PAGES)("%s guards itself", (file) => {
    expect(read(file)).toMatch(/if \(isHostedMode\(\)\) return <NotAvailable /);
  });

  it.each(CLOSED_PAGES.map(route))("%s still requires sign-in", (page) => {
    expect(isPublicPath(page)).toBe(false);
  });

  it("have no menu entry when hosted, and keep it in self-host", () => {
    const hrefs = (groups: typeof NAV_GROUPS) => groups.flatMap((g) => g.items.map((i) => i.href));
    expect(hrefs(visibleNavGroups(true)).filter(isHostedUnavailable)).toEqual([]);
    expect(hrefs(visibleNavGroups(false))).toEqual(expect.arrayContaining(["/analytics", "/marketplace"]));
  });

  it("are linked only from themselves and from lists that are filtered", () => {
    const link = /["'`]\/(setup|analytics|marketplace|hallucination|dev)(?=["'`/?#])/;
    const linking = [...sources("app"), ...sources("components"), ...sources("lib")]
      .filter((file) => !/^app\/(setup|analytics|marketplace|hallucination|dev)\//.test(file))
      .filter((file) => link.test(read(file)))
      .sort();
    // The sidebar's list is filtered (above); `paths.ts` defines the rule.
    expect(linking).toEqual(["components/shell/sidebar.tsx", "lib/auth/paths.ts"]);
  });
});
