// Hiding the CLI from hosted users must not change what self-host shows. The
// snapshots were recorded from the code as it was before that change. If nothing
// else changed (this test, its answers in `cli-pages.tsx` and
// `project-answers.mjs`, a library), a difference here is a change to the
// self-host product.

import { fireEvent, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import DesignSandboxPage from "@/app/%5Fdesign-sandbox/page";
import AlertsPage from "@/app/alerts/page";
import AuditPage from "@/app/audit/page";
import CrawlersPage from "@/app/crawlers/page";
import McpPage from "@/app/mcp/page";
import OverviewPage from "@/app/page";
import PromptsPage from "@/app/prompts/page";
import RecommendationsPage from "@/app/recommendations/page";
import RunDetailPage from "@/app/runs/[id]/page";
import SchedulesPage from "@/app/schedules/page";
import SentimentPage from "@/app/sentiment/page";
import { CommandPalette } from "@/components/shell/command-palette";

import { browserFetch, show } from "../support/cli-pages";
import { RUN_ID } from "../support/project-answers.mjs";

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
  vi.unstubAllEnvs();
});

const card = (text: string) => screen.getByText(text).closest("section");
const noQuery = { searchParams: Promise.resolve({}) };
const runDetail = () => RunDetailPage({ params: Promise.resolve({ id: RUN_ID }) });

describe("self-host output", () => {
  it("overview", async () => {
    await show(false, OverviewPage);
    expect(card("CLI ⇄ Web ⇄ MCP")).toMatchSnapshot();
    expect(screen.getByText(/anseo prompt run · then refresh/).parentElement).toMatchSnapshot();
    expect(screen.getByText(/^Run a prompt \(anseo/)).toMatchSnapshot();
    expect(screen.getByText(/^run a prompt \(anseo/)).toMatchSnapshot();
  });

  it("prompts", async () => {
    await show(false, () => <PromptsPage />);
    await screen.findByText("Copy as command");
    expect(card("Copy as command")).toMatchSnapshot();
    expect(card("Copy as command")?.parentElement?.children).toHaveLength(3);
  });

  it("run detail", async () => {
    await show(false, runDetail);
    expect(screen.getByRole("button", { name: "CLI" }).parentElement).toMatchSnapshot();
    fireEvent.click(screen.getByText("Raw JSON"));
    expect(card("Reproduce from CLI / MCP")?.parentElement).toMatchSnapshot();
  });

  it("schedules", async () => {
    await show(false, SchedulesPage);
    expect(screen.getByTestId("empty-state")).toMatchSnapshot();
    fireEvent.click(screen.getByTestId("open-add-schedule"));
    expect((await screen.findByText(/No prompts declared/)).closest("fieldset")).toMatchSnapshot();
  });

  it("alert rules", async () => {
    await show(false, AlertsPage);
    fireEvent.click(screen.getByText("Rules"));
    expect(screen.getByTestId("alerts-page")).toMatchSnapshot();
  });

  it("crawlers", async () => {
    await show(false, () => CrawlersPage(noQuery));
    expect(screen.getByTestId("crawlers-page")).toMatchSnapshot();
  });

  it("sentiment", async () => {
    await show(false, () => SentimentPage(noQuery));
    expect(screen.getByTestId("sentiment-page")).toMatchSnapshot();
  });

  it("audit", async () => {
    await show(false, AuditPage);
    expect(screen.getByTestId("audit-page")).toMatchSnapshot();
  });

  it("mcp", async () => {
    await show(false, McpPage);
    expect(screen.getByTestId("mcp-page")).toMatchSnapshot();
  });

  it("recommendations", async () => {
    await show(false, RecommendationsPage);
    expect(screen.getByTestId("recommendations-page")).toMatchSnapshot();
  });

  it("command palette", async () => {
    await show(false, () => <CommandPalette open onClose={() => {}} />);
    expect(screen.getByRole("dialog")).toMatchSnapshot();
  });

  it("design sandbox", async () => {
    await show(false, () => <DesignSandboxPage />);
    expect(screen.getAllByText("Code block")[0].closest("section")).toMatchSnapshot();
    expect(screen.getAllByText("Empty state")[0].closest("section")).toMatchSnapshot();
  });
});
