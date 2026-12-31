// Story 69.7 — the print view behind "PDF report".

import { fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { PrintReport } from "@/components/dashboards/print-report";
import type { Dashboard, DashboardDataResponse } from "@/lib/dashboards/types";

import { makeSpec } from "./dashboard-fixtures";

const widget = { widget_type: "kpi" as const, x: 0, w: 6, h: 2, options: {} };

const dashboard = {
  name: "Weekly",
  description: null,
  global_filters: {},
  widgets: [
    { ...widget, id: "a", title: "Visibility", y: 0 },
    { ...widget, id: "b", title: "Credit burn", y: 2 },
  ],
} as unknown as Dashboard;

const data = {
  widgets: [
    { ...widget, widget_id: "b", title: null, y: 2, widget: makeSpec({ recipe_id: "secret_recipe" }), error: { code: "billing_forbidden" } },
    { ...widget, widget_id: "a", title: null, y: 0, widget: makeSpec() },
  ],
} as unknown as DashboardDataResponse;

describe("PrintReport", () => {
  afterEach(() => {
    vi.useRealTimers();
    vi.restoreAllMocks();
  });

  it("prints in layout order, leaves withheld data out and closes", () => {
    vi.useFakeTimers();
    const print = vi.spyOn(window, "print").mockImplementation(() => {});
    const onClose = vi.fn();
    render(<PrintReport dashboard={dashboard} data={data} onClose={onClose} />);
    vi.runAllTimers();
    expect(print).toHaveBeenCalledTimes(1);

    const report = screen.getByRole("dialog", { name: "PDF report" });
    const titles = within(report).getAllByRole("heading", { level: 2 }).map((h) => h.textContent);
    expect(titles).toEqual(["Visibility", "Credit burn"]);
    const withheld = within(report).getByRole("region", { name: "Credit burn" });
    expect(withheld).toHaveTextContent("Widget withheld. Its data is not included.");
    expect(within(withheld).queryByRole("table")).not.toBeInTheDocument();
    expect(withheld).not.toHaveTextContent(/45\.2|secret_recipe/);
    expect(within(report).getByRole("region", { name: "Visibility" })).toHaveTextContent("45.2%");

    fireEvent.click(within(report).getByRole("button", { name: "Close report" }));
    expect(onClose).toHaveBeenCalled();
  });
});
