import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { GlobalFilterBar } from "@/components/dashboards/global-filter-bar";
import { withoutComparison } from "@/lib/dashboards/filters";
import type { GlobalFilters } from "@/lib/dashboards/types";
import { makeSpec } from "./dashboard-fixtures";

afterEach(cleanup);

function setup(props: { value?: GlobalFilters; canSave?: boolean; error?: string } = {}) {
  const onChange = vi.fn();
  const onSave = vi.fn();
  render(
    <GlobalFilterBar
      value={props.value ?? {}}
      saved={{}}
      canSave={props.canSave ?? true}
      error={props.error}
      onChange={onChange}
      onSave={onSave}
    />,
  );
  return { onChange, onSave };
}

describe("GlobalFilterBar", () => {
  it("changes date preset, providers, domain and compare", () => {
    const { onChange } = setup();
    fireEvent.click(screen.getByRole("button", { name: "7d" }));
    expect(onChange).toHaveBeenLastCalledWith({ window_days: 7 });
    fireEvent.click(screen.getByRole("button", { name: "OpenAI" }));
    expect(onChange).toHaveBeenLastCalledWith({ providers: ["openai"] });
    fireEvent.change(screen.getByLabelText("Domain"), { target: { value: "example.com" } });
    fireEvent.click(screen.getByRole("button", { name: "Apply domain" }));
    expect(onChange).toHaveBeenLastCalledWith({ domain: "example.com" });
    fireEvent.change(screen.getByLabelText("Compare"), { target: { value: "none" } });
    expect(onChange).toHaveBeenLastCalledWith({ compare: "none" });
  });

  it("does not offer previous-year comparison", () => {
    setup();
    const compare = screen.getByLabelText("Compare");
    const labels = Array.from(compare.querySelectorAll("option")).map((o) => o.textContent);
    expect(labels).toEqual(["No comparison", "Previous period"]);
    expect(screen.queryByText(/Previous-year comparison is unsupported/)).toBeNull();
  });

  it("shows a saved previous-year comparison as unsupported and lets the user switch", () => {
    const { onChange } = setup({ value: { compare: "previous_year" } });
    const compare = screen.getByLabelText("Compare") as HTMLSelectElement;
    expect(compare.value).toBe("previous_year");
    const unsupported = screen.getByRole("option", { name: "Previous year (unsupported)" });
    expect(unsupported).toBeDisabled();
    expect(screen.getByRole("status")).toHaveTextContent(
      "Previous-year comparison is unsupported, so no comparison is shown. Choose No comparison or Previous period.",
    );
    fireEvent.change(compare, { target: { value: "previous_period" } });
    expect(onChange).toHaveBeenLastCalledWith({ compare: "previous_period" });
  });

  it("turns a custom range into a window ending on the end date", () => {
    const { onChange } = setup();
    fireEvent.click(screen.getByRole("button", { name: "Custom" }));
    fireEvent.change(screen.getByLabelText("Start date"), { target: { value: "2026-05-01" } });
    fireEvent.change(screen.getByLabelText("End date"), { target: { value: "2026-05-10" } });
    fireEvent.click(screen.getByRole("button", { name: "Apply range" }));
    expect(onChange).toHaveBeenLastCalledWith({ window_days: 10, end_date: "2026-05-10" });
    fireEvent.change(screen.getByLabelText("End date"), { target: { value: "2026-04-01" } });
    fireEvent.click(screen.getByRole("button", { name: "Apply range" }));
    expect(screen.getByRole("alert")).toHaveTextContent("on or after");
  });

  it("lets a writer save a changed preset", () => {
    const { onSave } = setup({ value: { window_days: 7 } });
    fireEvent.click(screen.getByRole("button", { name: "Save preset" }));
    expect(onSave).toHaveBeenCalledOnce();
  });

  it("gives a viewer session-only filters and no save button", () => {
    setup({ canSave: false, value: { window_days: 7 } });
    expect(screen.queryByRole("button", { name: "Save preset" })).toBeNull();
    expect(screen.getByText(/this session only/)).toBeInTheDocument();
  });

  it("shows server validation errors inline", () => {
    setup({ error: "Check these settings: window_days must be integer in [1, 366]." });
    expect(screen.getByRole("alert")).toHaveTextContent("window_days must be");
  });

  it("strips compare deltas when no comparison applies", () => {
    const out = withoutComparison(
      makeSpec({
        series: [
          { id: "current", label: "c", points: [] },
          { id: "previous", label: "p", points: [] },
        ],
        table: { columns: ["key", "previous", "current", "delta"], rows: [["a", 1, 2, 1]] },
      }),
    );
    expect(out.kpi_summary[0].delta).toBeNull();
    expect(out.series.map((s) => s.id)).toEqual(["current"]);
    expect(out.table).toEqual({ columns: ["key", "current"], rows: [["a", 2]] });
  });
});
