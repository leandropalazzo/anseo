"use client";

import {
  useEffect,
  useRef,
  useState,
  type CSSProperties,
  type PointerEvent as ReactPointerEvent,
} from "react";

import { WidgetCard, type WidgetState } from "@/components/dashboards/widgets/widget-card";
import {
  applyKeyboardOp,
  GRID_COLUMNS,
  moveItem,
  resizeItem,
  sameLayout,
  sortReadingOrder,
  type GridItem,
} from "@/lib/dashboards/grid-layout";
import type { WidgetType } from "@/lib/dashboards/types";

const ROW_PX = 88;
const GAP_PX = 16;

export interface GridWidget extends GridItem {
  title: string;
  widgetType: WidgetType;
  state: WidgetState;
}

export function DashboardGrid({
  widgets,
  compare,
  editing,
  onLayout,
  onRemove,
}: {
  widgets: ReadonlyArray<GridWidget>;
  compare: boolean;
  editing: boolean;
  onLayout?: (items: GridItem[]) => void;
  onRemove?: (id: string) => void;
}) {
  const ref = useRef<HTMLDivElement>(null);
  const [preview, setPreview] = useState<GridItem[] | null>(null);
  const [announcement, setAnnouncement] = useState("");
  const cleanup = useRef<(() => void) | null>(null);

  useEffect(() => () => cleanup.current?.(), []);

  const base: GridItem[] = widgets.map(({ id, x, y, w, h }) => ({ id, x, y, w, h }));
  const positions = new Map((preview ?? base).map((item) => [item.id, item]));
  const ordered = sortReadingOrder(
    widgets.map((widget) => ({ ...widget, ...positions.get(widget.id) })),
  );

  const announce = (items: GridItem[], id: string) => {
    const item = items.find((i) => i.id === id);
    const title = widgets.find((w) => w.id === id)?.title ?? "Widget";
    if (item) {
      setAnnouncement(
        `${title}: column ${item.x + 1}, row ${item.y + 1}, ${item.w} wide, ${item.h} tall.`,
      );
    }
  };

  const commit = (items: GridItem[], id: string) => {
    announce(items, id);
    if (!sameLayout(items, base)) onLayout?.(items);
  };

  const startPointer = (id: string, mode: "move" | "resize", event: ReactPointerEvent) => {
    const item = base.find((i) => i.id === id);
    const grid = ref.current;
    if (!item || !grid || event.button !== 0) return;
    event.preventDefault();
    const column = (grid.getBoundingClientRect().width + GAP_PX) / GRID_COLUMNS || 1;
    const startX = event.clientX;
    const startY = event.clientY + window.scrollY;
    let next = base;
    const onMove = (move: PointerEvent) => {
      const dx = Math.round((move.clientX - startX) / column);
      const dy = Math.round((move.clientY + window.scrollY - startY) / (ROW_PX + GAP_PX));
      next =
        mode === "move"
          ? moveItem(base, id, item.x + dx, item.y + dy)
          : resizeItem(base, id, item.w + dx, item.h + dy);
      setPreview(next);
    };
    const stop = () => {
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", onUp);
      window.removeEventListener("pointercancel", stop);
      cleanup.current = null;
      setPreview(null);
    };
    const onUp = () => {
      stop();
      commit(next, id);
    };
    window.addEventListener("pointermove", onMove);
    window.addEventListener("pointerup", onUp);
    window.addEventListener("pointercancel", stop);
    cleanup.current = stop;
  };

  return (
    <>
      <p role="status" aria-live="polite" className="sr-only" data-testid="layout-announcer">
        {announcement}
      </p>
      <div ref={ref} className="dash-grid" data-testid="dashboard-grid">
        {ordered.map((widget) => (
          <div
            key={widget.id}
            className="dash-item"
            data-testid="dash-item"
            data-widget-id={widget.id}
            data-x={widget.x}
            data-y={widget.y}
            data-w={widget.w}
            data-h={widget.h}
            style={
              {
                "--gx": widget.x + 1,
                "--gy": widget.y + 1,
                "--gw": widget.w,
                "--gh": widget.h,
              } as CSSProperties
            }
          >
            <WidgetCard
              title={widget.title}
              widgetType={widget.widgetType}
              state={widget.state}
              compare={compare}
              edit={
                editing
                  ? {
                      onOp: (op) => commit(applyKeyboardOp(base, widget.id, op), widget.id),
                      onRemove: () => onRemove?.(widget.id),
                      onDragStart: (event) => startPointer(widget.id, "move", event),
                      onResizeStart: (event) => startPointer(widget.id, "resize", event),
                    }
                  : undefined
              }
            />
          </div>
        ))}
      </div>
    </>
  );
}
