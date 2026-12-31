"use client";

import { Lock, Move } from "lucide-react";
import {
  useEffect,
  useId,
  useLayoutEffect,
  useRef,
  useState,
  type PointerEvent as ReactPointerEvent,
  type ReactNode,
} from "react";

import { BUTTON, BUTTON_DANGER, CARD, DASHBOARD_KICKER } from "@/components/dashboards/ui";
import { CitationMatrixWidget } from "@/components/dashboards/widgets/citation-matrix";
import { ClaimGapListWidget } from "@/components/dashboards/widgets/claim-gap-list";
import { KpiStatWidget } from "@/components/dashboards/widgets/kpi-stat";
import { LineageBadge } from "@/components/dashboards/widgets/lineage-badge";
import { ProviderComparisonWidget } from "@/components/dashboards/widgets/provider-comparison";
import { ReadinessScatterWidget } from "@/components/dashboards/widgets/readiness-scatter";
import { TABLE_BLEED, type WidgetViewProps } from "@/components/dashboards/widgets/shared";
import { TimeSeriesWidget } from "@/components/dashboards/widgets/time-series";
import { isWithheld, type WithheldCode } from "@/lib/api/dashboards";
import type { KeyboardOp } from "@/lib/dashboards/grid-layout";
import { WIDGET_TYPES, type WidgetSpec, type WidgetType } from "@/lib/dashboards/types";

const VIEWS: Readonly<Record<WidgetType, (props: WidgetViewProps) => ReactNode>> = {
  kpi: KpiStatWidget,
  time_series: TimeSeriesWidget,
  provider_bar: ProviderComparisonWidget,
  citation_matrix: CitationMatrixWidget,
  readiness_scatter: ReadinessScatterWidget,
  claim_gap_list: ClaimGapListWidget,
};

const ERRORS: Readonly<Record<string, string>> = {
  brand_not_found: "The brand for this widget is no longer available.",
  domain_not_found: "The filtered domain was not found.",
  invalid_parameters: "These filters are not valid for this analysis.",
  recipe_timeout: "This analysis took too long. Try a shorter date range.",
  filter_failed: "This widget could not be loaded with the selected filters.",
};

const WITHHELD: Readonly<Record<WithheldCode, string>> = {
  billing_forbidden:
    "Billing analytics are only visible to owners, admins, and billing members.",
  brand_forbidden: "This widget references a brand that is not visible to your role.",
};

/** Anonymous visitors learn nothing about why a shared widget is unavailable. */
export const SHARED_WITHHELD_MESSAGE = "This widget isn't available on this shared dashboard.";

export interface WidgetState {
  loading?: boolean;
  spec?: WidgetSpec | null;
  /** A per-widget code or a readable message. */
  error?: string;
  /** Rendered on the public shared view. */
  shared?: boolean;
}

export interface EditControls {
  /** Current width in grid columns, shown as "N of 12". */
  columns?: number;
  onOp: (op: KeyboardOp) => void;
  onRemove: () => void;
  onDragStart: (event: ReactPointerEvent) => void;
  onResizeStart: (event: ReactPointerEvent) => void;
}

const OPS: ReadonlyArray<{ op: KeyboardOp; label: string; glyph: string }> = [
  { op: "left", label: "Move left", glyph: "←" },
  { op: "right", label: "Move right", glyph: "→" },
  { op: "up", label: "Move up", glyph: "↑" },
  { op: "down", label: "Move down", glyph: "↓" },
  { op: "wider", label: "Wider", glyph: "W+" },
  { op: "narrower", label: "Narrower", glyph: "W−" },
  { op: "taller", label: "Taller", glyph: "H+" },
  { op: "shorter", label: "Shorter", glyph: "H−" },
];

export function WidgetBody({
  widgetType,
  state,
  compare,
  compareRequested = compare,
  title,
}: {
  widgetType: WidgetType;
  state: WidgetState;
  compare: boolean;
  compareRequested?: boolean;
  title?: string;
}) {
  // Checked first: a withheld widget never renders data, even if a spec came with it.
  if (isWithheld(state.error)) {
    return (
      <div
        data-testid="widget-withheld"
        data-state="withheld"
        className="flex items-start gap-[8px] rounded-[var(--radius-sm)] border border-[color:var(--hairline)] px-[10px] py-[8px]"
      >
        <Lock aria-hidden size={16} className="mt-[2px] shrink-0 text-[color:var(--text-muted)]" />
        <div className="min-w-0">
          {state.shared ? (
            <p className="m-0 text-[color:var(--text-muted)]">{SHARED_WITHHELD_MESSAGE}</p>
          ) : (
            <>
              <p className="m-0 font-semibold">Widget withheld</p>
              <p className="m-0 text-[color:var(--text-muted)]">{WITHHELD[state.error]}</p>
            </>
          )}
        </div>
      </div>
    );
  }
  if (state.loading) {
    return (
      <p role="status" data-state="loading" className="m-0 text-[color:var(--text-muted)]">
        Loading widget…
      </p>
    );
  }
  if (state.error || !state.spec) {
    return (
      <p role="alert" data-state="error" className="m-0 text-[color:var(--danger)]">
        {ERRORS[state.error ?? ""] ?? "This widget could not be loaded."}
      </p>
    );
  }
  const { spec } = state;
  if (spec.status === "source_unavailable") {
    return (
      <div data-state="source_unavailable">
        <p className="m-0 font-semibold">Source unavailable</p>
        <p className="m-0 text-[color:var(--text-muted)]">
          {spec.message ?? "The data source for this analysis is not available."}
        </p>
      </div>
    );
  }
  if (spec.status === "empty") {
    return (
      <p data-state="empty" className="m-0 text-[color:var(--text-muted)]">
        {spec.message ?? "No data matches these parameters."}
      </p>
    );
  }
  const View = VIEWS[widgetType] ?? CitationMatrixWidget;
  return (
    <div data-state="ok">
      <View spec={spec} compare={compare} compareRequested={compareRequested} title={title} />
    </div>
  );
}

/**
 * One header toggle for the keyboard move and resize buttons, so they never
 * cover the widget until asked for. It stays open across repeated moves.
 */
function MoveResizeControl({ title, onOp }: { title: string; onOp: (op: KeyboardOp) => void }) {
  const [open, setOpen] = useState(false);
  const root = useRef<HTMLDivElement>(null);
  const toggle = useRef<HTMLButtonElement>(null);
  const popover = useRef<HTMLDivElement>(null);
  const popoverId = useId();

  // Closed by pressing or focusing elsewhere. Blur is not used: a layout change
  // can move this node and blur it for a moment.
  useEffect(() => {
    if (!open) return undefined;
    const outside = (event: Event) => {
      if (!root.current?.contains(event.target as Node)) setOpen(false);
    };
    document.addEventListener("pointerdown", outside);
    document.addEventListener("focusin", outside);
    return () => {
      document.removeEventListener("pointerdown", outside);
      document.removeEventListener("focusin", outside);
    };
  }, [open]);

  // A narrow widget at the left edge would push the popover off screen.
  useLayoutEffect(() => {
    const node = popover.current;
    if (!node) return;
    node.style.transform = "";
    const overflow = 8 - node.getBoundingClientRect().left;
    if (overflow > 0) node.style.transform = `translateX(${overflow}px)`;
  });

  return (
    <div
      ref={root}
      className="relative"
      onKeyDown={(event) => {
        if (!open || event.key !== "Escape") return;
        event.stopPropagation();
        setOpen(false);
        toggle.current?.focus();
      }}
    >
      <button
        ref={toggle}
        type="button"
        className={`${BUTTON} !bg-[color:var(--bg-elev-2)]`}
        aria-label={`Move or resize ${title}`}
        title="Move or resize"
        aria-expanded={open}
        aria-controls={open ? popoverId : undefined}
        onClick={() => setOpen((value) => !value)}
      >
        <Move aria-hidden size={14} />
      </button>
      {open && (
        <div
          ref={popover}
          id={popoverId}
          role="group"
          aria-label={`Move / Resize ${title}`}
          className="absolute right-0 top-full z-20 mt-[4px] grid w-max grid-cols-4 gap-[4px] rounded-[var(--radius-sm)] border border-[color:var(--border-strong)] bg-[color:var(--bg-elev)] p-[6px] shadow-[0_8px_24px_rgba(0,0,0,0.24)]"
        >
          {OPS.map(({ op, label, glyph }) => (
            <button
              key={op}
              type="button"
              className={BUTTON}
              aria-label={`${label}: ${title}`}
              title={label}
              onClick={() => onOp(op)}
            >
              <span aria-hidden>{glyph}</span>
            </button>
          ))}
        </div>
      )}
    </div>
  );
}

// The board's `.mono.note`: 12 px mono in the faint text colour.
const SIZE_LABEL =
  "shrink-0 font-[family-name:var(--font-mono)] text-[12px] leading-[13px] tabular-nums text-[color:var(--text-faint)]";

export function WidgetCard({
  title,
  widgetType,
  state,
  compare,
  compareRequested = compare,
  edit,
}: {
  title: string;
  widgetType: WidgetType;
  state: WidgetState;
  compare: boolean;
  compareRequested?: boolean;
  edit?: EditControls;
}) {
  const header = !(state.shared && isWithheld(state.error));
  // KPI cards are headline and figure only; every other type names itself first.
  const kicker = widgetType === "kpi" ? undefined : WIDGET_TYPES.find((t) => t.type === widgetType)?.label;
  const columns = edit?.columns;
  // The board's comparison table panel puts 8 px, not 14 px, around its title.
  const tight = widgetType === "citation_matrix";
  // The edit board puts 12 px between the title row and the panel body. A KPI
  // card is two grid rows tall and also carries the edit buttons and the
  // lineage line, so it keeps 4 px there: 12 px would push its change line and
  // secondary figures out of view.
  const editBodyGap = widgetType === "kpi" ? "pt-[4px]" : "pt-[12px]";
  return (
    <section
      aria-label={title}
      data-testid="widget-card"
      data-edit={edit ? "" : undefined}
      className={`${CARD} relative flex h-full min-h-0 min-w-0 flex-col ${edit ? "!border-dashed !border-[color:var(--border-strong)]" : ""}`}
    >
      {header && (
        // Edit mode adds the size label and the buttons, so the kicker row sits
        // 4 px above the title row.
        <header
          className={`flex flex-col ${edit ? "gap-[4px] px-[14px] pt-[14px]" : `${tight ? "gap-[8px]" : "gap-[14px]"} px-[20px] pt-[20px]`}`}
        >
          {!kicker && columns !== undefined && (
            // Sits in the top padding, so it takes no height from the card.
            <span data-testid="widget-size" className={`${SIZE_LABEL} absolute right-[14px] top-[1px]`}>
              {columns} of 12
            </span>
          )}
          {kicker && (
            <div className="flex items-baseline justify-between gap-[8px]">
              <p data-testid="widget-kicker" className={`${DASHBOARD_KICKER} min-w-0 truncate`}>{kicker}</p>
              {columns !== undefined && (
                <span data-testid="widget-size" className={`${SIZE_LABEL} ml-auto`}>
                  {columns} of 12
                </span>
              )}
            </div>
          )}
          <div className="flex items-center justify-between gap-[8px]">
          <h2 className={`m-0 min-w-0 truncate font-[family-name:var(--font-body)] font-semibold leading-[1.35] text-[color:var(--text)] ${edit ? "text-[14px]" : "text-[15px]"}`}>
            {title}
          </h2>
          {edit && (
            <div className="flex shrink-0 gap-[6px]">
              <button
                type="button"
                className={`${BUTTON} !bg-[color:var(--bg-elev-2)] cursor-grab max-md:hidden`}
                aria-label={`Drag ${title}. Arrow keys move, Shift and arrow keys resize.`}
                onPointerDown={edit.onDragStart}
                onKeyDown={(event) => {
                  const move = { ArrowLeft: "left", ArrowRight: "right", ArrowUp: "up", ArrowDown: "down" } as const;
                  const size = { ArrowLeft: "narrower", ArrowRight: "wider", ArrowUp: "shorter", ArrowDown: "taller" } as const;
                  const key = event.key as keyof typeof move;
                  if (!(key in move)) return;
                  event.preventDefault();
                  edit.onOp(event.shiftKey ? size[key] : move[key]);
                }}
                data-testid="drag-handle"
              >
                <span aria-hidden>⠿</span>
              </button>
              <MoveResizeControl title={title} onOp={edit.onOp} />
              <button
                type="button"
                className={BUTTON_DANGER}
                aria-label={`Remove ${title}`}
                onClick={edit.onRemove}
              >
                Remove
              </button>
            </div>
          )}
          </div>
        </header>
      )}
      <div
        data-testid="widget-content"
        // The side padding here is what the data table's edge-to-edge margin cancels.
        {...TABLE_BLEED}
        className={`min-h-0 flex-1 overflow-auto ${edit ? "px-[14px] pb-[4px]" : widgetType === "kpi" ? "px-[20px] pb-[4px]" : "px-[20px] pb-[12px]"} ${header ? (edit ? editBodyGap : tight ? "pt-[8px]" : "pt-[14px]") : "pt-[20px]"}`}
        tabIndex={0}
        role="group"
        aria-label={`${title} content`}
      >
        <WidgetBody
          widgetType={widgetType}
          state={state}
          compare={compare}
          compareRequested={compareRequested}
          title={title}
        />
      </div>
      {state.spec && !state.loading && !isWithheld(state.error) && (
        // The same side padding as the header and the body, so "Lineage" lines up.
        <footer
          data-testid="widget-footer"
          className={`border-t border-[color:var(--hairline)] py-[4px] ${edit ? "px-[14px]" : "px-[20px]"}`}
        >
          <LineageBadge spec={state.spec} />
        </footer>
      )}
      {edit && (
        <button
          type="button"
          tabIndex={-1}
          aria-label={`Resize ${title}`}
          data-testid="resize-handle"
          onPointerDown={edit.onResizeStart}
          className="absolute bottom-[4px] right-[4px] hidden h-[18px] w-[18px] cursor-nwse-resize touch-none items-center justify-center text-[color:var(--accent)] md:flex"
        >
          <svg aria-hidden width="18" height="18" viewBox="0 0 18 18" fill="none" stroke="currentColor" strokeWidth="2">
            <path d="M16 4L4 16M16 11L11 16" />
          </svg>
        </button>
      )}
    </section>
  );
}
