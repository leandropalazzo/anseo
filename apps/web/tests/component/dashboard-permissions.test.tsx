import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { DashboardLibrary } from "@/components/dashboards/dashboard-library";
import { DashboardWorkspace } from "@/components/dashboards/dashboard-workspace";

vi.mock("next/navigation", () => ({ useRouter: () => ({ push: vi.fn() }) }));

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

const json = (status: number, body: unknown) => new Response(JSON.stringify(body), { status });

const BOARD = {
  id: "d1",
  name: "Board one",
  description: "Old words",
  template_id: null,
  global_filters: {},
  is_pinned: false,
  pinned_at: null,
  created_by: null,
  updated_by: null,
  created_at: "2026-05-01T00:00:00Z",
  updated_at: "2026-05-01T00:00:00Z",
};

/** `permissions: undefined` leaves the field out; `fail` breaks the dashboard reads. */
function api({ permissions, fail = false }: { permissions?: unknown; fail?: boolean }) {
  const patches: unknown[] = [];
  vi.stubGlobal("fetch", async (path: string, init: RequestInit = {}) => {
    if (init.method === "PATCH") {
      patches.push(JSON.parse(String(init.body)));
      return json(200, { ...BOARD, widgets: [], permissions });
    }
    if (path === "/api/dashboard-templates") {
      return json(200, { templates: [{ template_id: "t", version: 1, name: "Starter", description: "d", widgets: [] }] });
    }
    if (fail) return json(500, { error: "internal_error", message: "broken" });
    if (path === "/api/dashboards") {
      return json(200, { dashboards: [{ ...BOARD, widget_count: 0 }], permissions });
    }
    if (path === "/api/dashboards/d1/data") return json(200, { widgets: [] });
    return json(200, { ...BOARD, widgets: [], permissions });
  });
  return patches;
}

const WRITER = { can_write: true, can_view_billing: true };
const READ_ONLY: Array<[string, unknown]> = [
  ["a viewer", { can_write: false, can_view_billing: false }],
  ["missing permissions", undefined],
  ["null permissions", null],
  ["a non-boolean grant", { can_write: "true" }],
];
const LIBRARY_WRITES = /New dashboard|Use template|Edit |Share |Delete |Pin |Duplicate /;
const WORKSPACE_WRITES = /Edit details|Edit layout|Add widget|^Share$|Save preset/;

describe("server-derived write permission", () => {
  it.each(READ_ONLY)("keeps the library read-only for %s", async (_, permissions) => {
    api({ permissions });
    render(<DashboardLibrary />);
    expect(await screen.findByText("You have read-only access to these dashboards.")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: LIBRARY_WRITES })).toBeNull();
  });

  it.each(READ_ONLY)("keeps a dashboard read-only for %s", async (_, permissions) => {
    api({ permissions });
    render(<DashboardWorkspace dashboardId="d1" />);
    await screen.findByText("This dashboard has no widgets yet.");
    expect(screen.queryByRole("button", { name: WORKSPACE_WRITES })).toBeNull();
  });

  it("offers no write control while loading or after a failed load", async () => {
    api({ permissions: WRITER, fail: true });
    render(<DashboardLibrary />);
    expect(screen.queryByRole("button", { name: LIBRARY_WRITES })).toBeNull();
    await screen.findByRole("alert");
    expect(screen.queryByRole("button", { name: LIBRARY_WRITES })).toBeNull();
    cleanup();
    render(<DashboardWorkspace dashboardId="d1" />);
    await screen.findByRole("alert");
    expect(screen.queryByRole("button", { name: WORKSPACE_WRITES })).toBeNull();
  });

  it("offers write controls when the server grants them", async () => {
    api({ permissions: WRITER });
    render(<DashboardLibrary />);
    expect(await screen.findByRole("button", { name: "New dashboard" })).toBeInTheDocument();
    cleanup();
    render(<DashboardWorkspace dashboardId="d1" />);
    expect(await screen.findByRole("button", { name: "Edit layout" })).toBeInTheDocument();
  });
});

describe("editing dashboard details", () => {
  it.each([
    ["the library", () => <DashboardLibrary />, "Edit Board one"],
    ["a dashboard", () => <DashboardWorkspace dashboardId="d1" />, "Edit details"],
  ])("renames and clears the description from %s", async (_, view, trigger) => {
    const patches = api({ permissions: WRITER });
    render(view());
    fireEvent.click(await screen.findByRole("button", { name: trigger }));
    const dialog = screen.getByTestId("edit-dialog");
    expect(within(dialog).getByLabelText("Name")).toHaveValue("Board one");
    fireEvent.change(within(dialog).getByLabelText("Name"), { target: { value: "  Renamed " } });
    fireEvent.change(within(dialog).getByLabelText("Description (optional)"), { target: { value: "" } });
    fireEvent.click(within(dialog).getByRole("button", { name: "Save changes" }));
    await waitFor(() => expect(screen.queryByTestId("edit-dialog")).toBeNull());
    expect(patches).toEqual([{ name: "Renamed", description: null }]);
  });
});
