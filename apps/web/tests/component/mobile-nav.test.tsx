import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { Topbar } from "@/components/shell/topbar";

vi.mock("next/navigation", () => ({
  usePathname: () => "/app/dashboards",
  useRouter: () => ({ push: vi.fn(), refresh: vi.fn() }),
}));

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  vi.unstubAllEnvs();
});

const json = (body: unknown) => new Response(JSON.stringify(body), { status: 200 });

describe("mobile menu", () => {
  it("offers the project switcher and links only while open", async () => {
    vi.stubGlobal("fetch", async (path: string) => {
      if (path === "/api/projects") {
        return json({ projects: [{ project_id: "p1", name: "anseo", created_at: "2026-05-01T00:00:00Z" }] });
      }
      if (path === "/api/serve/status") return json({ mode: "standalone", tier: "cloud" });
      if (path === "/api/projects/select") return json({ name: "anseo" });
      return json({ count: 0 });
    });
    render(<Topbar onOpenPalette={() => {}} />);
    const menu = screen.getByTestId("mobile-nav") as HTMLDetailsElement;
    expect(within(menu).queryByRole("link")).toBeNull();
    expect(screen.queryByTestId("project-switcher")).toBeNull();

    menu.open = true;
    fireEvent(menu, new Event("toggle"));
    const switcher = await within(menu).findByRole("button", { name: /Active project: anseo/ });
    fireEvent.click(switcher);
    expect(within(menu).getByRole("option", { name: "anseo" })).toBeInTheDocument();
    expect(within(menu).getByRole("navigation", { name: "Mobile" })).not.toContainElement(switcher);

    menu.open = false;
    fireEvent(menu, new Event("toggle"));
    expect(screen.queryByTestId("project-switcher")).toBeNull();
    expect(within(menu).queryByRole("link")).toBeNull();
  });

  it("opens the command palette and keeps the dev-mode link", () => {
    vi.stubGlobal("fetch", async () => json({ count: 0 }));
    vi.stubEnv("NEXT_PUBLIC_ANSEO_DEV_MODE", "1");
    const openPalette = vi.fn();
    render(<Topbar onOpenPalette={openPalette} />);
    const menu = screen.getByTestId("mobile-nav") as HTMLDetailsElement;
    menu.open = true;
    fireEvent(menu, new Event("toggle"));
    expect(within(menu).getByRole("link", { name: "Plugin Dev" })).toHaveAttribute("href", "/dev");
    fireEvent.click(within(menu).getByRole("button", { name: "Search or run a command" }));
    expect(openPalette).toHaveBeenCalledTimes(1);
    expect(menu.open).toBe(false);
    expect(within(menu).queryByRole("link")).toBeNull();
    expect(within(menu).getByText("Menu")).toHaveFocus();
  });
});
