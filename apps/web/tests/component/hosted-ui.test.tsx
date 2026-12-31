// Story 66.2: hosted navigation hides screens the API closes to users and adds
// the account actions; self-host navigation is unchanged.

import { render, screen, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { NotAvailable } from "@/components/auth/not-available";
import { HostedProvider } from "@/components/auth/hosted-context";
import { CommandPalette } from "@/components/shell/command-palette";
import { Sidebar } from "@/components/shell/sidebar";

vi.mock("next/navigation", () => ({
  usePathname: () => "/",
  useRouter: () => ({ push: vi.fn(), refresh: vi.fn() }),
  useSearchParams: () => new URLSearchParams(),
}));

const renderSidebar = (hosted: boolean) =>
  render(
    <HostedProvider hosted={hosted}>
      <Sidebar />
    </HostedProvider>,
  );

const hrefs = () => screen.queryAllByRole("link").map((link) => link.getAttribute("href"));

afterEach(() => vi.unstubAllGlobals());

describe("navigation", () => {
  it("offers no unavailable screen when hosted, and a way to sign out", () => {
    vi.stubGlobal("fetch", vi.fn(async () => Response.json({})));
    renderSidebar(true);
    for (const closed of ["/analytics", "/setup", "/marketplace", "/hallucination", "/dev"]) {
      expect(hrefs()).not.toContain(closed);
    }
    const menu = screen.getByTestId("account-menu");
    expect(within(menu).getByRole("link", { name: "Switch organization" })).toHaveAttribute(
      "href",
      "/select-organization",
    );
    const signOut = within(menu).getByRole("button", { name: "Sign out" });
    expect(signOut.closest("form")).toHaveAttribute("method", "post");
    expect(signOut.closest("form")).toHaveAttribute("action", "/logout");
  });

  it("keeps them, and no account menu, in self-host", () => {
    vi.stubGlobal("fetch", vi.fn(async () => Response.json({})));
    renderSidebar(false);
    expect(hrefs()).toContain("/analytics");
    expect(screen.queryByTestId("account-menu")).toBeNull();
  });
});

describe("command palette", () => {
  const CLI = ["anseo run --prompt vector-db", "anseo schedule list", "anseo benchmark"];

  const renderPalette = (hosted: boolean) =>
    render(
      <HostedProvider hosted={hosted}>
        <CommandPalette open onClose={() => {}} />
      </HostedProvider>,
    );

  it("offers no self-host CLI command when hosted", () => {
    renderPalette(true);
    const palette = screen.getByRole("dialog", { name: "Command palette" });
    // The CLI name is lower case; the product name is not.
    expect(palette).not.toHaveTextContent(/anseo/);
    expect(palette).not.toHaveTextContent(/CLI/);
    expect(screen.getByTestId("command-palette-input").getAttribute("placeholder")).not.toMatch(/CLI/);
    for (const label of ["Run prompt", "List schedules", "Run benchmark"]) {
      expect(within(palette).queryByRole("button", { name: new RegExp(label) })).toBeNull();
    }
    // Navigation and actions are still offered.
    expect(within(palette).getByRole("button", { name: /Toggle theme/ })).toBeInTheDocument();
    expect(within(palette).getAllByRole("button", { name: /^Go to / }).length).toBeGreaterThan(0);
  });

  it("keeps them in self-host", () => {
    renderPalette(false);
    const palette = screen.getByRole("dialog", { name: "Command palette" });
    for (const command of CLI) {
      expect(palette).toHaveTextContent(`$ ${command}`);
    }
    expect(palette).toHaveTextContent("copy CLI");
  });
});

describe("unavailable screen", () => {
  it("says so under its own title", () => {
    render(<NotAvailable title="Analytics" />);
    expect(screen.getByTestId("not-available")).toHaveTextContent("Analytics");
  });
});
