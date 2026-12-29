import { cleanup, render, screen, within } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";

import { axisTicks, TimeSeriesWidget } from "@/components/dashboards/widgets/time-series";
import { makeSpec } from "./dashboard-fixtures";

afterEach(cleanup);

const days = (values: Array<number | null>) =>
  values.map((y, i) => ({ x: i, date: `2026-05-0${i + 1}`, y }));

const show = (values: Array<number | null>, chart_type: "line" | "area" = "line") =>
  render(
    <TimeSeriesWidget
      spec={makeSpec({ chart_type, series: [{ id: "current", label: "Current", points: days(values) }] })}
      compare={false}
    />,
  );

const ticks = () => screen.getAllByTestId("y-tick").map((n) => n.textContent);

describe("TimeSeriesWidget", () => {
  it.each(["line", "area"] as const)("marks each isolated day of a %s chart outside the stretched SVG", (type) => {
    const { container } = show([4, null, 6, null, 5], type);
    const markers = screen.getAllByTestId("point-marker");
    expect(markers.map((m) => m.style.left)).toEqual(["0%", "50%", "100%"]);
    expect(markers[0].closest("svg")).toBeNull();
    expect(container.querySelectorAll("polyline, polygon")).toHaveLength(0);
  });

  it("keys each series' marker shape in the legend", () => {
    render(
      <TimeSeriesWidget
        spec={makeSpec({
          chart_type: "line",
          series: [
            { id: "current", label: "Current", points: days([4, null, 6]) },
            { id: "previous", label: "Previous", points: days([null, 5, null]) },
            { id: "other", label: "Other", points: days([1, 2, 3]) },
          ],
        })}
        compare={false}
      />,
    );
    const legend = within(screen.getAllByRole("list")[0]).getAllByRole("listitem");
    const key = (i: number) => within(legend[i]).queryByTestId("legend-marker");
    const [current, , previous] = screen.getAllByTestId("point-marker");
    expect(key(0)).toHaveClass("rounded-full");
    expect(current).toHaveClass("rounded-full");
    expect(key(1)).toHaveClass("rounded-none");
    expect(previous).toHaveClass("rounded-none");
    expect(key(2)).toBeNull();
  });

  it("breaks the line at a missing day instead of drawing zero", () => {
    const { container } = show([2, 3, null, 4, 5]);
    expect(container.querySelectorAll("polyline")).toHaveLength(2);
    expect(screen.queryByTestId("point-marker")).toBeNull();
    const rows = within(container.querySelector("table")!).getAllByRole("row");
    expect(rows[3]).toHaveTextContent("2026-05-03—");
  });

  it("labels a scale that lines up with the plot", () => {
    show([0, 50, 100]);
    expect(ticks()).toEqual(["0%", "25%", "50%", "75%", "100%"]);
    const [bottom, , , , top] = screen.getAllByTestId("y-tick");
    expect([bottom.style.top, top.style.top]).toEqual(["98%", "2%"]);
    expect(screen.getByTestId("y-axis")).toHaveClass("tabular-nums");
    expect(screen.getByRole("img", { name: /peak 100/ })).toBeInTheDocument();
  });

  it.each<[string, number[], number[]]>([
    ["non-negative data from zero", [40, 45], [0, 20, 40, 60]],
    ["all-equal values", [5, 5], [0, 2, 4, 6]],
    ["all zero", [0, 0], [0, 0.25, 0.5, 0.75, 1]],
    ["no values", [], [0, 0.25, 0.5, 0.75, 1]],
    ["negative values", [-3, -8], [-8, -6, -4, -2, 0]],
    ["mixed signs", [-10, 30], [-10, 0, 10, 20, 30]],
  ])("chooses ticks for %s", (_, values, expected) => {
    expect(axisTicks(values)).toEqual(expected);
  });
});
