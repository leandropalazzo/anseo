import { describe, expect, it } from "vitest";

import {
  applyKeyboardOp,
  canPointerDrag,
  clampItem,
  itemsOverlap,
  moveDown,
  moveItem,
  reorderItem,
  resizeItem,
  rowsFromPixels,
  resolveCollisions,
  sortReadingOrder,
  toLayoutPayload,
  type GridItem,
} from "@/lib/dashboards/grid-layout";

const item = (id: string, x: number, y: number, w: number, h: number): GridItem => ({ id, x, y, w, h });

function expectValid(items: GridItem[]) {
  for (const a of items) {
    expect(a.x).toBeGreaterThanOrEqual(0);
    expect(a.x).toBeLessThan(12);
    expect(a.w).toBeGreaterThanOrEqual(1);
    expect(a.w).toBeLessThanOrEqual(12 - a.x);
    expect(a.y).toBeGreaterThanOrEqual(0);
    expect(a.h).toBeGreaterThanOrEqual(1);
    for (const b of items) expect(itemsOverlap(a, b)).toBe(false);
  }
}

const layout = [item("a", 0, 0, 6, 4), item("b", 6, 0, 6, 4), item("c", 0, 4, 12, 2)];

describe("grid layout", () => {
  it("clamps every dimension into the 12-column grid", () => {
    expect(clampItem(item("a", 20, -3, 40, 0))).toEqual(item("a", 0, 0, 12, 1));
    expect(clampItem(item("a", 10, 2, 4, 99))).toEqual(item("a", 8, 2, 4, 24));
    expect(clampItem(item("a", Number.NaN, 0, 3, 2)).x).toBe(0);
  });

  it("detects overlap but not shared edges", () => {
    expect(itemsOverlap(layout[0], layout[1])).toBe(false);
    expect(itemsOverlap(layout[0], item("z", 5, 3, 2, 2))).toBe(true);
  });

  it("keeps the anchor in place and pushes collisions down", () => {
    const out = resolveCollisions([item("a", 0, 0, 6, 4), item("b", 0, 0, 6, 4)], "b");
    expect(out.find((i) => i.id === "b")?.y).toBe(0);
    expect(out.find((i) => i.id === "a")?.y).toBe(4);
    expectValid(out);
  });

  it("reflows after a move", () => {
    const out = moveItem(layout, "b", 0, 0);
    expect(out.find((i) => i.id === "b")).toMatchObject({ x: 0, y: 0 });
    expectValid(out);
  });

  it("resizes without moving the left edge", () => {
    const out = resizeItem(layout, "b", 99, 6);
    expect(out.find((i) => i.id === "b")).toMatchObject({ x: 6, w: 6, h: 6 });
    expectValid(out);
  });

  it("applies every keyboard operation within bounds", () => {
    const ops = ["left", "right", "up", "down", "wider", "narrower", "taller", "shorter"] as const;
    for (const op of ops) {
      for (const id of ["a", "b", "c"]) expectValid(applyKeyboardOp(layout, id, op));
    }
    expect(applyKeyboardOp(layout, "a", "narrower")[0].w).toBe(5);
    // "c" sits directly beneath "a", so moving down swaps past it.
    expect(applyKeyboardOp(layout, "a", "down")[0].y).toBe(2);
    // Moving up onto a neighbour swaps their order.
    expect(sortReadingOrder(applyKeyboardOp([item("a", 0, 0, 12, 1), item("b", 0, 1, 12, 1)], "b", "up"))[0].id).toBe("b");
  });

  it("orders for the single-column view and builds the payload", () => {
    const shuffled = [layout[2], layout[1], layout[0]];
    expect(sortReadingOrder(shuffled).map((i) => i.id)).toEqual(["a", "b", "c"]);
    expect(toLayoutPayload(shuffled)[0]).toEqual({ widget_id: "a", x: 0, y: 0, w: 6, h: 4 });
  });
});

const order = (items: GridItem[]) => sortReadingOrder(items).map((i) => i.id);

describe("moving down and reordering", () => {
  const stack = [item("a", 0, 0, 12, 4), item("b", 0, 4, 12, 4)];

  it("moves down past the widget below", () => {
    const out = applyKeyboardOp(stack, "a", "down");
    expect(out).toEqual([item("a", 0, 4, 12, 4), item("b", 0, 0, 12, 4)]);
    expectValid(out);
  });

  it("closes a gap one row at a time before swapping", () => {
    let out = [item("a", 0, 0, 12, 2), item("b", 0, 3, 12, 2)];
    out = moveDown(out, "a");
    expect(order(out)).toEqual(["a", "b"]);
    out = moveDown(out, "a");
    expect(order(out)).toEqual(["b", "a"]);
    expectValid(out);
  });

  it("passes several widgets side by side", () => {
    const out = moveDown([item("a", 0, 0, 12, 2), item("b", 0, 2, 6, 3), item("c", 6, 2, 6, 2)], "a");
    expect(order(out)).toEqual(["b", "c", "a"]);
    expectValid(out);
  });

  it("swaps reading-order neighbours for the single-column view", () => {
    const down = reorderItem(layout, "a", 1);
    expect(order(down)).toEqual(["b", "a", "c"]);
    expectValid(down);
    const up = reorderItem(layout, "c", -1);
    expect(order(up)).toEqual(["a", "c", "b"]);
    expectValid(up);
    expect(reorderItem(layout, "a", -1)).toEqual(layout);
    expect(reorderItem(layout, "c", 1)).toEqual(layout);
  });
});

describe("pointer drag", () => {
  it("converts pixels to rows using the rendered row pitch (88px + 16px gap)", () => {
    expect(rowsFromPixels(0)).toBe(0);
    expect(rowsFromPixels(104)).toBe(1);
    expect(rowsFromPixels(312)).toBe(3);
    expect(rowsFromPixels(-208)).toBe(-2);
    expect(rowsFromPixels(51)).toBe(0);
  });

  it("is off for touch and below 768px", () => {
    expect(canPointerDrag("mouse", 1280)).toBe(true);
    expect(canPointerDrag("pen", 768)).toBe(true);
    expect(canPointerDrag("touch", 1280)).toBe(false);
    expect(canPointerDrag("mouse", 767)).toBe(false);
  });
});
