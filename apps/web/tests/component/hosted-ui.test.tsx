// Story 66.2: hosted navigation hides screens the API closes to users and adds
// the account actions; self-host navigation is unchanged.

import { render, screen, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { NotAvailable } from "@/components/auth/not-available";
import { HostedProvider } from "@/components/auth/hosted-context";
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

describe("unavailable screen", () => {
  it("says so under its own title", () => {
    render(<NotAvailable title="Analytics" />);
    expect(screen.getByTestId("not-available")).toHaveTextContent("Analytics");
  });
});
