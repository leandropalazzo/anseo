// Fails when a string in the dashboard source (`app`, `components`, `lib`)
// matches a pattern in `cli-copy.ts`, unless an exception below applies. The
// aim is that whoever adds a command decides what a hosted user sees instead.
//
// It parses the source, so comments do not count, and looks at string literals,
// the text in templates and JSX text. One that matches must be
//   - in the self-host branch of a `?:` or `&&` check on `hosted` or
//     `isHostedMode()`,
//   - in the folder of a route that answers "not available" when hosted. These
//     files are skipped, even a part that an open page also uses, or
//   - in a file listed below. A test checks the reason for each listed file,
//     except for the two sample data files in `lib`.
//
// It cannot see a command assembled at run time from harmless pieces, text that
// comes from the API, or a wrong value behind the name `hosted`. The hosted
// browser test reads rendered pages, where these can show, but the API there is
// a stand-in.

import { readdirSync, readFileSync, statSync } from "node:fs";
import path from "node:path";

import ts from "typescript";
import { describe, expect, it } from "vitest";

import { isHostedUnavailable } from "@/lib/auth/paths";

import { CLI_COMMAND, TERMINAL_HINT } from "../support/cli-copy";

const ROOT = path.resolve(__dirname, "../..");

/** Rendered only from the self-host branch of a hosted check (verified below). */
const SELF_HOST_COMPONENTS: Record<string, string> = {
  CliParity: "app/_components/cli-parity.tsx",
  ConnectSource: "app/crawlers/_components/connect-source.tsx",
  ActivityLog: "app/mcp/_components/activity-log.tsx",
  ConnectOverMcp: "app/mcp/_components/connect-over-mcp.tsx",
};

/** Chosen by an id that hosted mode removes from the list of choices. */
const REMOVED_CHOICES: Record<string, { file: string; chooser: string; rule: RegExp }> = {
  StepInit: {
    file: "app/(onboarding)/_components/step-init.tsx",
    chooser: "app/(onboarding)/onboarding/page.tsx",
    rule: /hosted \? STEPS\.filter\(\(s\) => s\.id !== "init"\) : STEPS/,
  },
  DeploySection: {
    file: "app/settings/_components/deploy.tsx",
    chooser: "app/settings/page.tsx",
    rule: /HOSTED_SECTIONS: ReadonlySet<SectionId> = new Set\(\["projects", "providers", "brand"\]\)/,
  },
};

/** Sample data, and a file that nothing imports. */
const NOT_SHOWN_HOSTED: Record<string, string> = {
  "app/prompts/_components/schedule-editor.tsx": "imported by nothing",
  "lib/mock.ts": "demo data, which hosted mode never uses",
  "lib/mock-ops.ts": "the sample first-run log, played only in self-host",
};

const sources = (directory: string): string[] =>
  readdirSync(path.join(ROOT, directory)).flatMap((name) => {
    const relative = `${directory}/${name}`;
    if (statSync(path.join(ROOT, relative)).isDirectory()) return sources(relative);
    return /\.tsx?$/.test(name) && !/\.test\.tsx?$/.test(name) ? [relative] : [];
  });

const FILES = [...sources("app"), ...sources("components"), ...sources("lib")];
const read = (file: string) => readFileSync(path.join(ROOT, file), "utf8");
const parse = (file: string, text = read(file)) =>
  ts.createSourceFile(
    file,
    text,
    ts.ScriptTarget.Latest,
    true,
    file.endsWith("x") ? ts.ScriptKind.TSX : ts.ScriptKind.TS,
  );

const isHosted = (node: ts.Expression): boolean => /^(hosted|isHostedMode\(\))$/.test(node.getText());

/** True for `!hosted` and `!isHostedMode()`, alone or joined to other conditions
 *  with `&&`. When such a condition holds, the page is not hosted. */
function impliesSelfHost(node: ts.Expression): boolean {
  if (ts.isParenthesizedExpression(node)) return impliesSelfHost(node.expression);
  if (ts.isPrefixUnaryExpression(node)) {
    return node.operator === ts.SyntaxKind.ExclamationToken && isHosted(node.operand);
  }
  return (
    ts.isBinaryExpression(node) &&
    node.operatorToken.kind === ts.SyntaxKind.AmpersandAmpersandToken &&
    (impliesSelfHost(node.left) || impliesSelfHost(node.right))
  );
}

function inSelfHostBranch(node: ts.Node): boolean {
  for (let child = node, parent = node.parent; parent; child = parent, parent = parent.parent) {
    if (ts.isConditionalExpression(parent)) {
      if (child === parent.whenFalse && isHosted(parent.condition)) return true;
      if (child === parent.whenTrue && impliesSelfHost(parent.condition)) return true;
    }
    if (
      ts.isBinaryExpression(parent) &&
      parent.operatorToken.kind === ts.SyntaxKind.AmpersandAmpersandToken &&
      child === parent.right &&
      impliesSelfHost(parent.left)
    ) {
      return true;
    }
  }
  return false;
}

function walk(node: ts.Node, visit: (node: ts.Node) => void): void {
  visit(node);
  node.forEachChild((child) => walk(child, visit));
}

/** The strings that match a pattern and are not in a self-host branch. */
function undecided(source: ts.SourceFile): string[] {
  const found: string[] = [];
  walk(source, (node) => {
    const text =
      ts.isStringLiteralLike(node) || ts.isJsxText(node) || ts.isTemplateLiteralToken(node)
        ? node.text
        : null;
    if (text === null || !(CLI_COMMAND.test(text) || TERMINAL_HINT.test(text))) return;
    if (inSelfHostBranch(node)) return;
    const { line } = source.getLineAndCharacterOfPosition(node.getStart());
    found.push(`${source.fileName}:${line + 1} ${text.trim().split("\n")[0]}`);
  });
  return found;
}

/** Files in the folder of a route that answers "not available" when hosted. */
const closedScreen = (file: string) => {
  const route = `/${file.replace(/^app\//, "").replace(/\/page\.tsx$/, "").replace(/\[[^\]]+\]/, "sample")}`;
  return file.startsWith("app/") && !route.startsWith("/mcp/_") && isHostedUnavailable(route);
};

const LISTED = new Set([
  ...Object.values(SELF_HOST_COMPONENTS),
  ...Object.values(REMOVED_CHOICES).map((choice) => choice.file),
  ...Object.keys(NOT_SHOWN_HOSTED),
]);

/** The JSX tags of a component, with whether each is in a self-host branch. */
const usages = (component: string) =>
  FILES.flatMap((file) => {
    const places: { file: string; selfHost: boolean }[] = [];
    walk(parse(file), (node) => {
      if (!ts.isJsxSelfClosingElement(node) && !ts.isJsxOpeningElement(node)) return;
      if (node.tagName.getText() === component) places.push({ file, selfHost: inSelfHostBranch(node) });
    });
    return places;
  });

describe("CLI commands in the dashboard source", () => {
  it("are shown only where hosted mode has been decided", () => {
    const places = FILES.filter((file) => !closedScreen(file) && !LISTED.has(file)).flatMap((file) =>
      undecided(parse(file)),
    );
    expect(places).toEqual([]);
  });

  it.each(Object.keys(SELF_HOST_COMPONENTS))("<%s> is rendered only in self-host", (component) => {
    const places = usages(component);
    expect(places.length).toBeGreaterThan(0);
    expect(places.filter((place) => !place.selfHost)).toEqual([]);
  });

  it.each(Object.entries(REMOVED_CHOICES))("<%s> is not a hosted choice", (component, { chooser, rule }) => {
    expect(usages(component).map((place) => place.file)).toEqual([chooser]);
    expect(read(chooser)).toMatch(rule);
  });

  it("the unused file is still unused", () => {
    expect(FILES.filter((file) => /from ".*\/schedule-editor"/.test(read(file)))).toEqual([]);
  });

  it("lists no file that has nothing to hide", () => {
    expect([...LISTED].filter((file) => undecided(parse(file)).length === 0)).toEqual([]);
  });
});

describe("the check itself", () => {
  const check = (jsx: string) => undecided(parse("sample.tsx", `const view = <div>${jsx}</div>;`));

  it.each([
    ["text", "Run <code>anseo prompt add</code>"],
    ["an attribute", '<Empty hint="CLI parity: anseo report" />'],
    ["a template", "<Code code={`anseo run --prompt ${text}`} />"],
    ["another command", '<Code code="curl http://localhost/x" />'],
    ["the hosted branch", '{hosted ? "anseo report" : "text"}'],
    ["a check on something else", '{ready && "anseo report"}'],
  ])("reports a command in %s", (_, jsx) => {
    expect(check(jsx)).toHaveLength(1);
  });

  it.each([
    ["the self-host branch", '{hosted ? "text" : "anseo report"}'],
    ["a self-host condition", '{!hosted && ready && <code>anseo report</code>}'],
    ["a comment", "{/* anseo report */}"],
    ["a storage key", '<div data-key="anseo-theme" />'],
  ])("accepts %s", (_, jsx) => {
    expect(check(jsx)).toEqual([]);
  });
});
