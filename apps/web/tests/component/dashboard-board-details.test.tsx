import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";

import { formatEdited } from "@/components/dashboards/dashboard-library";
import { Heading } from "@/components/dashboards/ui";
import { WidgetCard } from "@/components/dashboards/widgets/widget-card";
import { makeSpec } from "./dashboard-fixtures";

afterEach(cleanup);

describe("Story 69.7 board alignment details", () => {
  it("gives the page subtitle the board's muted colour, size, line height and width", () => {
    render(
      <Heading kicker="Dashboard library" title="Build the view you need">
        Start from an empty canvas or a template.
      </Heading>,
    );
    const subtitle = screen.getByText("Start from an empty canvas or a template.");
    for (const cls of ["max-w-[68ch]", "text-[15px]", "leading-[1.55]", "text-[color:var(--text-muted)]"]) {
      expect(subtitle.classList.contains(cls)).toBe(true);
    }
  });

  it("formats the library edited date as on the board", () => {
    expect(formatEdited("2026-12-27T10:00:00Z")).toBe("27 Dec");
    expect(formatEdited("2026-09-07T23:30:00Z")).toBe("7 Sep");
    expect(formatEdited("not a date")).toBe("not a date");
  });

  const kpi = (metric_id: string, delta: number) =>
    makeSpec({
      recipe_id: "custom",
      kpi_summary: [{ metric_id, label: "Measure", value: 10, unit: "count", delta }],
    });

  it.each([
    ["share_of_voice", 2.5, "favourable", "mt-[14px]"],
    ["share_of_voice", -2.5, "unfavourable", "mt-[14px]"],
    ["claim_gap_count", -3, "favourable", "mt-[14px]"],
    ["claim_gap_count", 3, "unfavourable", "mt-[14px]"],
    ["share_of_voice", 0, "neutral", "mt-[14px]"],
  ])("colours the %s change line (%s) as %s and spaces it 14 px under the value", (metric, delta, tone) => {
    render(<WidgetCard title="Measure" widgetType="kpi" state={{ spec: kpi(metric, delta) }} compare />);
    const line = screen.getByTestId("delta-badge");
    expect(line).toHaveAttribute("data-tone", tone);
    expect(line.classList.contains("mt-[14px]")).toBe(true);
    expect(screen.getByTestId("widget-content").classList.contains("pt-[14px]")).toBe(true);
  });
});
