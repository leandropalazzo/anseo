import { cleanup, render, screen, within } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";

import { ParamEditor } from "@/components/dashboards/param-editor";
import { ClaimGapListWidget } from "@/components/dashboards/widgets/claim-gap-list";
import { DataTable } from "@/components/dashboards/widgets/shared";
import { WidgetCard } from "@/components/dashboards/widgets/widget-card";
import type { RecipeDetail } from "@/lib/dashboards/types";
import { makeSpec, RECIPE } from "./dashboard-fixtures";

afterEach(cleanup);

const hasAll = (element: Element, classes: string[]) => {
  for (const cls of classes) {
    expect(element.classList.contains(cls), `expected class ${cls} on <${element.tagName.toLowerCase()}>`).toBe(true);
  }
};

const hasNone = (element: Element, classes: string[]) => {
  for (const cls of classes) {
    expect(element.classList.contains(cls), `unexpected class ${cls} on <${element.tagName.toLowerCase()}>`).toBe(false);
  }
};

describe("Story 69.7 round 6: data table", () => {
  const table = {
    columns: ["provider", "share_of_voice", "mention_runs"],
    rows: [
      ["openai", 45.2, 12],
      ["anthropic", 30.1, 8],
    ],
  };
  const renderTable = () => render(<DataTable table={table} caption="Share of voice" />);

  it("makes the first cell of every body row a row header and leaves the rest as cells", () => {
    renderTable();
    const rowHeaders = screen.getAllByRole("rowheader");
    expect(rowHeaders).toHaveLength(table.rows.length);
    for (const header of rowHeaders) {
      expect(header.tagName).toBe("TH");
      expect(header).toHaveAttribute("scope", "row");
      const row = header.closest("tr") as HTMLTableRowElement;
      expect(row.firstElementChild).toBe(header);
      expect(within(row).getAllByRole("rowheader")).toHaveLength(1);
      expect(within(row).getAllByRole("cell")).toHaveLength(table.columns.length - 1);
    }
    expect(screen.getAllByRole("cell")).toHaveLength(table.rows.length * (table.columns.length - 1));
  });

  it("sets row headers in the semibold body font and text colour, not the mono figure style", () => {
    renderTable();
    for (const header of screen.getAllByRole("rowheader")) {
      hasAll(header, ["text-left", "font-semibold", "text-[color:var(--text)]", "px-[16px]", "py-[12px]"]);
      hasNone(header, ["font-[family-name:var(--font-mono)]", "tabular-nums"]);
    }
    for (const cell of screen.getAllByRole("cell")) {
      hasAll(cell, ["tabular-nums", "font-[family-name:var(--font-mono)]", "px-[16px]", "py-[12px]"]);
    }
  });

  it("sets column headers in mono 11 px uppercase faint text with the board's tracking and padding", () => {
    renderTable();
    const headers = screen.getAllByRole("columnheader");
    expect(headers).toHaveLength(table.columns.length);
    for (const header of headers) {
      expect(header).toHaveAttribute("scope", "col");
      hasAll(header, [
        "font-[family-name:var(--font-mono)]",
        "text-[11px]",
        "uppercase",
        "tracking-[0.08em]",
        "text-[color:var(--text-faint)]",
        "px-[16px]",
        "py-[12px]",
      ]);
    }
  });

  it("runs the scroll wrapper to the panel edges, with the edit-mode inset variant", () => {
    renderTable();
    const wrapper = screen.getByRole("region", { name: "Share of voice, scrollable table" });
    hasAll(wrapper, ["-mx-[20px]", "[[data-edit]_&]:-mx-[14px]", "max-w-none", "overflow-x-auto"]);
    hasNone(wrapper, ["max-w-full"]);
  });
});

describe("Story 69.7 round 6: widget card edit marker", () => {
  const state = { spec: makeSpec() };
  const edit = { columns: 6, onOp: () => {}, onRemove: () => {}, onDragStart: () => {}, onResizeStart: () => {} };

  it("marks the card with data-edit only in edit mode", () => {
    render(<WidgetCard title="Viewing" widgetType="provider_bar" state={state} compare={false} />);
    expect(screen.getByRole("region", { name: "Viewing" })).not.toHaveAttribute("data-edit");
    cleanup();

    render(<WidgetCard title="Editing" widgetType="provider_bar" state={state} compare={false} edit={edit} />);
    expect(screen.getByRole("region", { name: "Editing" })).toHaveAttribute("data-edit");
  });
});

describe("Story 69.7 round 6: claim gap list", () => {
  const spec = makeSpec({
    chart_type: "list",
    table: {
      columns: ["claim", "provider", "support", "fact_key"],
      rows: [
        ["Acme has no free tier.", "openai", "contradicted", "pricing"],
        ["Acme supports SSO.", "anthropic", "unsupported", null],
      ],
    },
  });
  const renderList = () => render(<ClaimGapListWidget spec={spec} compare={false} />);

  it("lays each item out as a column with the board's gap, padding, text size and divider", () => {
    renderList();
    const items = screen.getAllByRole("listitem");
    expect(items).toHaveLength(2);
    for (const item of items) {
      hasAll(item, [
        "flex",
        "flex-col",
        "items-start",
        "gap-[6px]",
        "pt-[12px]",
        "pb-[12px]",
        "text-[13px]",
        "border-t",
        "border-[color:var(--border)]",
      ]);
      hasNone(item, ["py-[6px]", "border-[color:var(--hairline)]"]);
    }
  });

  it("puts the status pill first, then the claim, then the provider and fact line", () => {
    renderList();
    const [first] = screen.getAllByRole("listitem");
    const children = Array.from(first.children);
    expect(children).toHaveLength(3);
    const [pill, claim, meta] = children;

    expect(pill.tagName).toBe("SPAN");
    expect(pill).toHaveTextContent(/^Contradicted$/);
    expect(claim.tagName).toBe("P");
    expect(claim).toHaveTextContent(/^Acme has no free tier\.$/);
    hasAll(claim, ["m-0", "break-words"]);
    expect(pill.compareDocumentPosition(claim) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();

    expect(meta.tagName).toBe("P");
    expect(meta).toHaveTextContent("Fact: pricing");
    // The pill no longer sits inside the provider/fact line.
    expect(within(meta as HTMLElement).queryByText("Contradicted")).toBeNull();
    hasAll(meta, ["m-0", "flex", "flex-wrap", "items-center", "gap-[8px]", "text-[color:var(--text-muted)]"]);
    hasNone(meta, ["mt-[2px]"]);
  });

  it("keeps the provider line and drops the fact when a row has no fact", () => {
    renderList();
    const second = screen.getAllByRole("listitem")[1];
    const [pill, claim, meta] = Array.from(second.children);
    expect(pill).toHaveTextContent(/^Unsupported$/);
    expect(claim).toHaveTextContent(/^Acme supports SSO\.$/);
    expect(meta.children).toHaveLength(1);
    expect(meta).not.toHaveTextContent("Fact:");
  });

  it("omits the pill and the provider/fact line when the row carries neither", () => {
    render(
      <ClaimGapListWidget
        spec={makeSpec({ chart_type: "list", table: { columns: ["claim"], rows: [["Acme is open source."]] } })}
        compare={false}
      />,
    );
    const item = screen.getByRole("listitem");
    expect(item.children).toHaveLength(1);
    expect(item.firstElementChild).toHaveTextContent(/^Acme is open source\.$/);
  });
});

describe("Story 69.7 round 6: Add panel query builder", () => {
  const recipe: RecipeDetail = {
    ...RECIPE,
    parameter_schema: {
      ...RECIPE.parameter_schema,
      properties: {
        ...RECIPE.parameter_schema.properties,
        providers: { type: "array", items: { type: "string", enum: ["openai", "anthropic"] } },
      },
    },
  };
  const renderEditor = (board: boolean) =>
    render(<ParamEditor recipe={recipe} value={{ window_days: 30 }} onChange={() => {}} board={board} />);

  it("lays the board fields out on a one-then-two column grid with 12 px gaps", () => {
    const { container } = renderEditor(true);
    const grid = container.firstElementChild as HTMLElement;
    hasAll(grid, ["grid", "grid-cols-1", "gap-[12px]", "sm:grid-cols-2"]);
    hasNone(grid, ["flex", "flex-col", "gap-[8px]"]);
    // Window field and Providers group are direct grid items.
    expect(grid.children).toHaveLength(2);
    expect(screen.getByRole("spinbutton", { name: "Window (days)" }).closest("div")?.parentElement).toBe(grid);
  });

  it("spans the Providers group across both columns as one wrapping row", () => {
    const { container } = renderEditor(true);
    const group = screen.getByRole("group", { name: "Providers" });
    expect(group.parentElement).toBe(container.firstElementChild);
    hasAll(group, ["sm:col-span-2", "flex", "flex-wrap", "items-center", "gap-[8px]"]);
  });

  it("names the Providers group from an inline span label rather than a legend", () => {
    renderEditor(true);
    const group = screen.getByRole("group", { name: "Providers" });
    expect(group.querySelector("legend")).toBeNull();

    const label = within(group).getByText("Providers");
    expect(label.tagName).toBe("SPAN");
    expect(label.id).not.toBe("");
    expect(group).toHaveAttribute("aria-labelledby", label.id);
    expect(group.firstElementChild).toBe(label);
    hasAll(label, ["text-[12px]", "font-semibold"]);
    hasNone(label, ["mb-[6px]"]);

    // The hint still describes the group.
    expect(group).toHaveAccessibleDescription("Select none to include all providers.");
  });

  it("flattens the toggles wrapper so the toggles sit inline with the label", () => {
    renderEditor(true);
    const group = screen.getByRole("group", { name: "Providers" });
    const toggles = within(group).getAllByRole("checkbox");
    expect(toggles).toHaveLength(2);
    const wrapper = toggles[0].closest("label")?.parentElement as HTMLElement;
    expect(wrapper.parentElement).toBe(group);
    hasAll(wrapper, ["contents"]);
    hasNone(wrapper, ["flex", "flex-wrap", "gap-[8px]"]);
    expect(within(group).getByText("Providers").nextElementSibling).toBe(wrapper);
  });

  it("keeps the stacked layout and the legend outside the board", () => {
    const { container } = renderEditor(false);
    const root = container.firstElementChild as HTMLElement;
    hasAll(root, ["flex", "flex-col", "gap-[8px]"]);
    hasNone(root, ["grid", "sm:grid-cols-2"]);

    const group = screen.getByRole("group", { name: "Providers" });
    expect(group).not.toHaveAttribute("aria-labelledby");
    expect(group.querySelector("legend")).toHaveTextContent("Providers");
    hasNone(group, ["sm:col-span-2"]);
  });
});
