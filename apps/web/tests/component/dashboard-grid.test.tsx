import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { DashboardGrid, type GridWidget } from "@/components/dashboards/dashboard-grid";

const width = window.innerWidth;
const setWidth = (value: number) => Object.defineProperty(window, "innerWidth", { configurable: true, value });

afterEach(() => {
  cleanup();
  setWidth(width);
});

const widget = (id: string, y: number): GridWidget => ({
  id,
  x: 0,
  y,
  w: 12,
  h: 4,
  title: id,
  widgetType: "kpi",
  state: { loading: true },
});

function setup(widgets = [widget("A", 0)]) {
  const onLayout = vi.fn();
  render(<DashboardGrid widgets={widgets} compare={false} editing onLayout={onLayout} />);
  return onLayout;
}

/** jsdom has no PointerEvent, so build one from a mouse event. */
function drag(target: Element, dy: number, pointerType = "mouse") {
  const down = new MouseEvent("pointerdown", { bubbles: true, button: 0, clientY: 0 });
  Object.defineProperty(down, "pointerType", { value: pointerType });
  fireEvent(target, down);
  fireEvent(window, new MouseEvent("pointermove", { clientY: dy }));
  fireEvent(window, new MouseEvent("pointerup"));
}

describe("DashboardGrid pointer and menu editing", () => {
  it("moves and resizes by whole row pitches", () => {
    const onLayout = setup();
    drag(screen.getByTestId("drag-handle"), 312);
    expect(onLayout).toHaveBeenLastCalledWith([{ id: "A", x: 0, y: 3, w: 12, h: 4 }]);
    drag(screen.getByTestId("resize-handle"), 208);
    expect(onLayout).toHaveBeenLastCalledWith([{ id: "A", x: 0, y: 0, w: 12, h: 6 }]);
  });

  it.each([
    ["touch", 1280],
    ["mouse", 767],
  ])("ignores a %s drag at %ipx", (pointerType, viewport) => {
    setWidth(viewport);
    const onLayout = setup();
    drag(screen.getByTestId("drag-handle"), 312, pointerType);
    drag(screen.getByTestId("resize-handle"), 208, pointerType);
    expect(onLayout).not.toHaveBeenCalled();
    expect(screen.getByTestId("drag-handle")).toHaveClass("max-md:hidden");
  });

  it("keeps the move popover open across moves and closes it on Escape", () => {
    const onLayout = setup([{ ...widget("A", 0), w: 6 }]);
    const toggle = screen.getByRole("button", { name: "Move or resize A" });
    expect(toggle).toHaveAttribute("aria-expanded", "false");
    fireEvent.click(toggle);
    expect(toggle).toHaveAttribute("aria-expanded", "true");
    const right = screen.getByRole("button", { name: "Move right: A" });
    right.focus();
    fireEvent.click(right);
    fireEvent.click(right);
    expect(onLayout).toHaveBeenCalledTimes(2);
    expect(screen.getByTestId("layout-announcer")).toHaveTextContent("column 2");
    expect(right).toHaveFocus();
    fireEvent.keyDown(right, { key: "Escape" });
    expect(screen.queryByRole("button", { name: "Move right: A" })).toBeNull();
    expect(toggle).toHaveFocus();
  });

  it("closes the move popover when pressing elsewhere", () => {
    setup();
    fireEvent.click(screen.getByRole("button", { name: "Move or resize A" }));
    fireEvent.pointerDown(document.body);
    expect(screen.queryByRole("group", { name: "Move / Resize A" })).toBeNull();
  });

  it("reorders with the menu in the single-column view", () => {
    setWidth(375);
    const onLayout = setup([widget("A", 0), widget("B", 4)]);
    expect(screen.queryByRole("button", { name: "Move down: A" })).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Move or resize A" }));
    fireEvent.click(screen.getByRole("button", { name: "Move down: A" }));
    expect(onLayout).toHaveBeenLastCalledWith([
      { id: "A", x: 0, y: 4, w: 12, h: 4 },
      { id: "B", x: 0, y: 0, w: 12, h: 4 },
    ]);
  });
});
