// Hosted customers have no CLI, so no hosted page names a command, a terminal
// or a local config file. What self-host shows is in
// `selfhost-cli-unchanged.test.tsx`.

import { fireEvent, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import DesignSandboxPage from "@/app/%5Fdesign-sandbox/page";
import AlertsPage from "@/app/alerts/page";
import AuditPage from "@/app/audit/page";
import CrawlersPage from "@/app/crawlers/page";
import McpPage from "@/app/mcp/page";
import { ToolBrowser } from "@/app/mcp/_components/tool-browser";
import OverviewPage from "@/app/page";
import PromptsPage from "@/app/prompts/page";
import RecommendationsPage from "@/app/recommendations/page";
import RunDetailPage from "@/app/runs/[id]/page";
import SchedulesPage from "@/app/schedules/page";
import SentimentPage from "@/app/sentiment/page";
import { CommandPalette } from "@/components/shell/command-palette";

import { CLI_COMMAND, TERMINAL_HINT } from "../support/cli-copy";
import { browserFetch, show, withData } from "../support/cli-pages";
import { EMPTY_PROJECT_RUN_ID } from "../support/project-answers.mjs";

vi.mock("next/navigation", () => ({
  notFound: vi.fn(),
  usePathname: () => "/",
  useRouter: () => ({ push: vi.fn(), refresh: vi.fn(), replace: vi.fn() }),
  useSearchParams: () => new URLSearchParams(),
}));
vi.mock("@/lib/api/_client", async (original) => ({
  ...(await original<typeof import("@/lib/api/_client")>()),
  getJson: async (path: string) => (await import("../support/cli-pages")).emptyProject(path),
}));

const realFetch = window.fetch;
beforeEach(() => {
  window.fetch = vi.fn<typeof fetch>(browserFetch);
});
afterEach(() => {
  window.fetch = realFetch;
  withData.clear();
  vi.unstubAllEnvs();
});

const noQuery = { searchParams: Promise.resolve({}) };

/** The markup, so attributes (placeholders, titles, labels) count as well. */
function expectNoCommand() {
  expect(document.body.innerHTML).not.toMatch(CLI_COMMAND);
  expect(document.body.innerHTML).not.toMatch(TERMINAL_HINT);
}

describe("hosted pages name no command", () => {
  it("overview", async () => {
    await show(true, OverviewPage);
    expect(screen.getAllByText("No runs yet")).toHaveLength(2);
    expectNoCommand();
  });

  it("prompts point at Schedules", async () => {
    await show(true, () => <PromptsPage />);
    const card = (await screen.findByText("Run this prompt")).closest("section")!;
    expect(card).toHaveTextContent(
      "Add this prompt to a schedule on the Schedules page, then choose Run now on that schedule.",
    );
    expect(within(card).getByRole("link", { name: "Schedules" })).toHaveAttribute("href", "/schedules");
    expectNoCommand();
  });

  it("run detail says a run cannot be replayed", async () => {
    await show(true, () => RunDetailPage({ params: Promise.resolve({ id: EMPTY_PROJECT_RUN_ID }) }));
    expect(screen.queryByRole("button", { name: "CLI" })).toBeNull();
    expect(screen.getByRole("button", { name: "Copy" })).toBeInTheDocument();
    fireEvent.click(screen.getByText("Raw JSON"));
    expect(screen.getByText("Raw response")).toBeInTheDocument();
    expect(
      screen.getByText("Replaying a single run is not available in the hosted product yet."),
    ).toBeInTheDocument();
    expectNoCommand();
  });

  it("schedules", async () => {
    await show(true, SchedulesPage);
    expect(screen.getByTestId("empty-state").textContent).toBe(
      "No schedules declared yet. Add one above.",
    );
    fireEvent.click(screen.getByTestId("open-add-schedule"));
    const hint = await screen.findByText(/No prompts declared/);
    expect(hint).toHaveTextContent("No prompts declared in this project. Add one on the Prompts page.");
    expect(within(hint).getByRole("link", { name: "Prompts" })).toHaveAttribute("href", "/prompts");
    expectNoCommand();
  });

  it("alert rules", async () => {
    await show(true, AlertsPage);
    fireEvent.click(screen.getByText("Rules"));
    expect(screen.getByText("No alert rules yet.")).toBeInTheDocument();
    expect(
      screen.getByText("Adding and editing alert rules is not available in the hosted product yet."),
    ).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "New rule" })).toBeNull();
    expectNoCommand();
  });

  it("crawlers", async () => {
    await show(true, () => CrawlersPage(noQuery));
    expect(
      screen.getByText("Connecting a log source is not available in the hosted product yet."),
    ).toBeInTheDocument();
    expect(screen.getByText("No crawl-to-refer data").nextElementSibling).toBeNull();
    expectNoCommand();
  });

  it("crawlers with activity show the data and no log source", async () => {
    withData.add("/v1/crawlers/metrics");
    await show(true, () => CrawlersPage(noQuery));
    expect(screen.getByText("GPTBot")).toBeInTheDocument();
    expect(screen.getByTestId("crawlers-page").lastElementChild).toHaveTextContent("Crawl-to-refer ratio");
    expectNoCommand();
  });

  it("crawlers with activity still offer the log source in self-host", async () => {
    withData.add("/v1/crawlers/metrics");
    await show(false, () => CrawlersPage(noQuery));
    expect(screen.getByText("GPTBot")).toBeInTheDocument();
    expect(screen.getByTestId("crawlers-page").lastElementChild).toHaveTextContent(/anseo crawl/);
  });

  it("sentiment", async () => {
    await show(true, () => SentimentPage(noQuery));
    expect(
      screen.getByText("Run prompts so the extractor can classify mention tone."),
    ).toBeInTheDocument();
    expectNoCommand();
  });

  it("audit keeps its form", async () => {
    await show(true, AuditPage);
    expect(screen.getByTestId("audit-run-button")).toBeInTheDocument();
    expect(screen.queryByText(/parity/)).toBeNull();
    expectNoCommand();
  });

  it("mcp keeps the tool catalogue", async () => {
    await show(true, McpPage);
    expect(screen.getByTestId("mcp-tool-get_visibility")).toBeInTheDocument();
    expect(
      screen.getByText("Connecting an MCP client is not available in the hosted product yet."),
    ).toBeInTheDocument();
    expectNoCommand();
  });

  it("mcp without tools does not ask for a server check", async () => {
    await show(true, () => <ToolBrowser tools={[]} connect={null} />);
    expect(screen.getByText("No tools could be loaded.")).toBeInTheDocument();
  });

  it("mcp without tools is unchanged in self-host", async () => {
    await show(false, () => <ToolBrowser tools={[]} connect={null} />);
    expect(
      screen.getByText("No tools available — check that the API server is running."),
    ).toBeInTheDocument();
  });

  it("recommendations point at Generate", async () => {
    await show(true, RecommendationsPage);
    expect(screen.getByTestId("recommendations-empty").textContent).toBe(
      "No active recommendations. Use Generate to produce them.",
    );
    expect(screen.getByRole("button", { name: "Generate" })).toBeInTheDocument();
    expectNoCommand();
  });

  it("command palette keeps navigation and actions", async () => {
    await show(true, () => <CommandPalette open onClose={() => {}} />);
    expect(screen.getByText("Go to Prompts")).toBeInTheDocument();
    expect(screen.getByText("Toggle theme")).toBeInTheDocument();
    for (const query of ["anseo", "benchmark", "run prompt"]) {
      fireEvent.change(screen.getByTestId("command-palette-input"), { target: { value: query } });
      expect(screen.getByText("No matches")).toBeInTheDocument();
    }
    fireEvent.change(screen.getByTestId("command-palette-input"), { target: { value: "" } });
    expectNoCommand();
  });

  it("design sandbox", async () => {
    await show(true, () => <DesignSandboxPage />);
    expect(screen.getAllByText("Create your first prompt.")).toHaveLength(2);
    expectNoCommand();
  });
});
