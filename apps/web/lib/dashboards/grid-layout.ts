// Pure 12-column grid math for the dashboard workspace. Bounds mirror the
// API's position validation.

import type { LayoutItem } from "@/lib/dashboards/types";

export const GRID_COLUMNS = 12;
export const MAX_HEIGHT = 24;
export const MAX_ROW = 10_000;

export interface GridItem {
  id: string;
  x: number;
  y: number;
  w: number;
  h: number;
}

const clamp = (value: number, min: number, max: number) =>
  Math.min(max, Math.max(min, Number.isFinite(value) ? Math.round(value) : min));

/** Keep the size where possible and slide the item back inside the grid. */
export function clampItem<T extends GridItem>(item: T): T {
  const w = clamp(item.w, 1, GRID_COLUMNS);
  return {
    ...item,
    w,
    h: clamp(item.h, 1, MAX_HEIGHT),
    x: clamp(item.x, 0, GRID_COLUMNS - w),
    y: clamp(item.y, 0, MAX_ROW),
  };
}

export function itemsOverlap(a: GridItem, b: GridItem): boolean {
  return (
    a.id !== b.id &&
    a.x < b.x + b.w &&
    b.x < a.x + a.w &&
    a.y < b.y + b.h &&
    b.y < a.y + a.h
  );
}

export function sortReadingOrder<T extends GridItem>(items: ReadonlyArray<T>): T[] {
  return [...items].sort((a, b) => a.y - b.y || a.x - b.x || a.id.localeCompare(b.id));
}

/**
 * Remove every overlap by pushing items down. The anchor (the item the user is
 * moving) stays put. Input order is preserved.
 */
export function resolveCollisions<T extends GridItem>(
  items: ReadonlyArray<T>,
  anchorId?: string,
): T[] {
  const clamped = items.map(clampItem);
  const ordered = sortReadingOrder(clamped).sort(
    (a, b) => Number(b.id === anchorId) - Number(a.id === anchorId),
  );
  const placed: T[] = [];
  for (const item of ordered) {
    let candidate = item;
    for (;;) {
      const hits = placed.filter((other) => itemsOverlap(candidate, other));
      if (hits.length === 0) break;
      candidate = { ...candidate, y: Math.max(...hits.map((o) => o.y + o.h)) };
    }
    placed.push(candidate);
  }
  const byId = new Map(placed.map((item) => [item.id, item]));
  return clamped.map((item) => byId.get(item.id) ?? item);
}

export function moveItem<T extends GridItem>(
  items: ReadonlyArray<T>,
  id: string,
  x: number,
  y: number,
): T[] {
  return resolveCollisions(
    items.map((item) => (item.id === id ? clampItem({ ...item, x, y }) : item)),
    id,
  );
}

/** Resizing keeps the left edge fixed, so width stops at the grid's edge. */
export function resizeItem<T extends GridItem>(
  items: ReadonlyArray<T>,
  id: string,
  w: number,
  h: number,
): T[] {
  return resolveCollisions(
    items.map((item) =>
      item.id === id
        ? clampItem({ ...item, w: clamp(w, 1, GRID_COLUMNS - clampItem(item).x), h })
        : item,
    ),
    id,
  );
}

export function toLayoutPayload(items: ReadonlyArray<GridItem>): LayoutItem[] {
  return sortReadingOrder(items).map(({ id, x, y, w, h }) => ({ widget_id: id, x, y, w, h }));
}

export type KeyboardOp =
  | "left"
  | "right"
  | "up"
  | "down"
  | "wider"
  | "narrower"
  | "taller"
  | "shorter";

export function applyKeyboardOp<T extends GridItem>(
  items: ReadonlyArray<T>,
  id: string,
  op: KeyboardOp,
): T[] {
  const item = items.find((i) => i.id === id);
  if (!item) return [...items];
  switch (op) {
    case "left":
      return moveItem(items, id, item.x - 1, item.y);
    case "right":
      return moveItem(items, id, item.x + 1, item.y);
    case "up":
      return moveItem(items, id, item.x, item.y - 1);
    case "down":
      return moveItem(items, id, item.x, item.y + 1);
    case "wider":
      return resizeItem(items, id, item.w + 1, item.h);
    case "narrower":
      return resizeItem(items, id, item.w - 1, item.h);
    case "taller":
      return resizeItem(items, id, item.w, item.h + 1);
    case "shorter":
      return resizeItem(items, id, item.w, item.h - 1);
  }
}

export function sameLayout(a: ReadonlyArray<GridItem>, b: ReadonlyArray<GridItem>): boolean {
  return JSON.stringify(toLayoutPayload(a)) === JSON.stringify(toLayoutPayload(b));
}
