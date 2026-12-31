"use client";

// Small shared primitives for the Citation Intelligence views.

import { useEffect, useId, useRef, type ReactNode } from "react";

export const CARD =
  "rounded-[var(--radius)] border border-[color:var(--border)] bg-[color:var(--bg-elev)]";

export const BUTTON =
  "inline-flex min-h-[28px] cursor-pointer items-center justify-center gap-[6px] rounded-[var(--radius-sm)] border border-[color:var(--border)] bg-[color:var(--bg-elev)] px-[10px] py-[4px] text-[length:var(--font-size-sm)] text-[color:var(--text)] hover:bg-[color:var(--bg-elev-2)] disabled:cursor-not-allowed disabled:opacity-60";

export const BUTTON_PRIMARY =
  "inline-flex min-h-[28px] cursor-pointer items-center justify-center gap-[6px] rounded-[var(--radius-sm)] border border-[color:var(--accent)] bg-[color:var(--accent)] px-[10px] py-[4px] text-[length:var(--font-size-sm)] font-semibold text-[color:var(--accent-ink)] disabled:cursor-not-allowed disabled:opacity-60";

export const BUTTON_DANGER =
  "inline-flex min-h-[28px] cursor-pointer items-center justify-center gap-[6px] rounded-[var(--radius-sm)] border border-[color:var(--danger)] bg-transparent px-[10px] py-[4px] text-[length:var(--font-size-sm)] text-[color:var(--danger)] disabled:cursor-not-allowed disabled:opacity-60";

export const INPUT =
  "min-h-[28px] min-w-0 max-w-full rounded-[var(--radius-sm)] border border-[color:var(--border-strong)] bg-[color:var(--bg-elev)] px-[8px] py-[3px] text-[length:var(--font-size-sm)] text-[color:var(--text)]";

export const KICKER =
  "m-0 font-[family-name:var(--font-mono)] text-[length:var(--font-size-xs)] uppercase tracking-[0.12em] text-[color:var(--text-muted)]";

// The five dashboard boards use larger controls, accent kickers and larger
// headings than the companion views, so those have their own classes.
export const DASHBOARD_KICKER =
  "m-0 font-[family-name:var(--font-mono)] text-[11px] uppercase leading-[1.2] tracking-[0.14em] text-[color:var(--accent)]";

/**
 * `.h2` on the boards, with the design system's smaller size on phones. The
 * design system's `html .h2` rule sets the 1.08 line height and balanced wrap.
 */
export const DASHBOARD_H2 =
  "font-display m-0 text-balance break-words text-[23px] font-normal leading-[1.08] min-[761px]:text-[36px]";

/**
 * Root of the two dashboard pages. The boards' `.main` has 40 px above the
 * content and 48 px at each side (24 px and 16 px up to 900 px wide). The
 * shared app shell already gives 20 px on each of those, so this adds or
 * removes the difference without changing the shell for other pages. It also
 * removes the app's 0.01em letter spacing, which the boards do not have.
 */
export const DASHBOARD_PAGE =
  "-mx-[4px] pt-[4px] tracking-[0em] min-[901px]:mx-0 min-[901px]:px-[28px] min-[901px]:pt-[20px]";

// `.btn`: one line of text with 11 px above and below, 44 px tall in a row of
// actions, a single line from 761 px wide, and 45% opacity when disabled.
const BOARD_CONTROL_BASE =
  "inline-flex min-h-[44px] cursor-pointer items-center justify-center gap-[8px] rounded-[var(--radius-sm)] border font-semibold leading-none min-[761px]:whitespace-nowrap disabled:cursor-not-allowed disabled:opacity-45";

// `.btn` has 11 px by 16 px padding and `.btn--sm` has 7 px by 11 px.
const BOARD_CONTROL = `${BOARD_CONTROL_BASE} px-[16px] py-[11px]`;
const BOARD_CONTROL_SMALL = `${BOARD_CONTROL_BASE} px-[11px] py-[7px]`;

// The boards' `.btn` fill. The border darkens on hover, as the two fills are close.
export const BOARD_BUTTON = `${BOARD_CONTROL} border-[color:var(--border)] bg-[color:var(--bg-elev-2)] text-[14px] text-[color:var(--text)] hover:bg-[color:var(--bg-elev)] enabled:hover:border-[color:var(--border-strong)]`;

export const BOARD_BUTTON_PRIMARY = `${BOARD_CONTROL} border-[color:var(--accent)] bg-[color:var(--accent)] text-[14px] text-[color:var(--accent-ink)] enabled:hover:opacity-90`;

/** Library card actions: full touch height with the boards' small button text. */
export const BOARD_BUTTON_SMALL = `${BOARD_CONTROL_SMALL} border-[color:var(--border)] bg-[color:var(--bg-elev-2)] text-[12px] text-[color:var(--text)] hover:bg-[color:var(--bg-elev)] enabled:hover:border-[color:var(--border-strong)]`;

export const BOARD_BUTTON_SMALL_DANGER = `${BOARD_CONTROL_SMALL} border-[color:var(--danger)] bg-transparent text-[12px] text-[color:var(--danger)]`;

// The board's `.sel` uses `--border`, which is under 1.4:1 against the field
// and the page. A text field has no fill or label of its own to mark its edge,
// so it keeps `--border-strong`, which meets the 3:1 non-text minimum.
export const BOARD_INPUT =
  "min-h-[44px] min-w-0 max-w-full rounded-[var(--radius-sm)] border border-[color:var(--border-strong)] bg-[color:var(--bg-elev)] px-[12px] py-[6px] text-[14px] font-normal text-[color:var(--text)]";

export const BOARD_FIELD = "flex min-w-0 flex-col gap-[6px] text-[12px] font-semibold";

// The boards' `.pill` and `.pill--accent`: sentence case on a tinted fill.
const PILL_BASE =
  "inline-flex shrink-0 items-center gap-[6px] whitespace-nowrap rounded-[var(--radius-sm)] border px-[8px] py-[3px] font-[family-name:var(--font-mono)] text-[12px] leading-[1.4]";

export const PILL = `${PILL_BASE} border-[color:var(--border)] bg-[color:color-mix(in_oklch,var(--bg-elev-2)_80%,transparent)] text-[color:var(--text-muted)]`;

// The soft accent is layered over the card surface so the accent text keeps AA
// contrast when the pill sits on a tinted banner.
export const PILL_ACCENT = `${PILL_BASE} border-[color:color-mix(in_oklch,var(--accent)_45%,transparent)] bg-[color:var(--bg-elev)] bg-[image:linear-gradient(var(--accent-soft),var(--accent-soft))] text-[color:var(--accent)]`;

// The boards' `.pill--ok`, `.pill--warn` and `.pill--danger` status tones.
export const PILL_OK = `${PILL_BASE} border-[color:color-mix(in_oklch,var(--ok)_40%,transparent)] bg-[color:color-mix(in_oklch,var(--ok)_12%,transparent)] text-[color:var(--ok)]`;

export const PILL_WARN = `${PILL_BASE} border-[color:color-mix(in_oklch,var(--warn)_40%,transparent)] bg-[color:color-mix(in_oklch,var(--warn)_12%,transparent)] text-[color:var(--warn)]`;

export const PILL_DANGER = `${PILL_BASE} border-[color:color-mix(in_oklch,var(--danger)_40%,transparent)] bg-[color:color-mix(in_oklch,var(--danger)_12%,transparent)] text-[color:var(--danger)]`;

export function Heading({
  kicker,
  title,
  children,
}: {
  kicker: string;
  title: ReactNode;
  children?: ReactNode;
}) {
  return (
    <div className="flex min-w-0 flex-col gap-[12px]">
      <p className={DASHBOARD_KICKER}>{kicker}</p>
      <h1 className="font-display m-0 text-balance break-words text-[30px] font-normal leading-[1.08] text-[color:var(--text)] min-[761px]:text-[48px]">
        {title}
      </h1>
      {children && (
        <p className="m-0 max-w-[68ch] text-[15px] leading-[1.55] text-[color:var(--text-muted)]">{children}</p>
      )}
    </div>
  );
}

export function ErrorNote({ children }: { children: ReactNode }) {
  return (
    <div
      role="alert"
      className="rounded-[var(--radius)] border border-[color:var(--danger)] px-[12px] py-[8px] text-[color:var(--danger)]"
    >
      {children}
    </div>
  );
}

const FOCUSABLE =
  'a[href], button:not([disabled]), input:not([disabled]), select:not([disabled]), textarea:not([disabled]), summary, [tabindex]:not([tabindex="-1"])';

/** Modal dialog or right-hand drawer with focus trap and Escape to close. */
export function Dialog({
  open,
  onClose,
  title,
  kicker,
  variant = "modal",
  board = false,
  testId,
  drawerClassName = "max-w-[560px]",
  children,
}: {
  open: boolean;
  onClose: () => void;
  title: string;
  kicker?: string;
  variant?: "modal" | "drawer";
  /** Uses the dashboard boards' heading and control sizes. */
  board?: boolean;
  testId?: string;
  /** Width limit of the drawer variant; it is always full width below it. */
  drawerClassName?: string;
  children: ReactNode;
}) {
  const ref = useRef<HTMLDivElement>(null);
  const titleId = useId();
  const closeRef = useRef(onClose);

  useEffect(() => {
    closeRef.current = onClose;
  }, [onClose]);

  useEffect(() => {
    if (!open) return undefined;
    const previous = document.activeElement as HTMLElement | null;
    const overflow = document.body.style.overflow;
    document.body.style.overflow = "hidden";
    ref.current?.focus();
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        closeRef.current();
        return;
      }
      if (event.key !== "Tab" || !ref.current) return;
      const items = ref.current.querySelectorAll<HTMLElement>(FOCUSABLE);
      if (items.length === 0) return;
      const first = items[0];
      const last = items[items.length - 1];
      if (event.shiftKey && (document.activeElement === first || document.activeElement === ref.current)) {
        event.preventDefault();
        last.focus();
      } else if (!event.shiftKey && document.activeElement === last) {
        event.preventDefault();
        first.focus();
      }
    };
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("keydown", onKey);
      document.body.style.overflow = overflow;
      previous?.focus();
    };
  }, [open]);

  if (!open) return null;
  const drawer = variant === "drawer";
  // The boards' drawer has 32px padding on desktop and no rule under its header.
  const boardDrawer = drawer && board;
  return (
    <div
      className={`fixed inset-0 z-50 flex ${drawer ? "justify-end" : "items-center justify-center p-[12px]"}`}
    >
      <div
        aria-hidden
        className="absolute inset-0 bg-black/40"
        onClick={() => closeRef.current()}
      />
      <div
        ref={ref}
        role="dialog"
        aria-modal="true"
        aria-labelledby={titleId}
        tabIndex={-1}
        data-testid={testId}
        className={[
          "relative flex min-w-0 flex-col overflow-hidden border-[color:var(--border)] bg-[color:var(--bg-elev)]",
          drawer
            ? `h-full w-full border-l ${drawerClassName}`
            : "max-h-full w-full max-w-[640px] rounded-[var(--radius)] border",
        ].join(" ")}
      >
        <div
          className={`flex items-start justify-between ${boardDrawer ? "gap-[16px] px-[16px] pt-[16px] min-[761px]:px-[32px] min-[761px]:pt-[32px]" : "gap-[12px] border-b border-[color:var(--hairline)] px-[16px] py-[12px]"}`}
        >
          <div className={boardDrawer ? "flex min-w-0 flex-col gap-[12px]" : "min-w-0"}>
            {kicker && <p className={board ? DASHBOARD_KICKER : KICKER}>{kicker}</p>}
            <h2 id={titleId} className={board ? DASHBOARD_H2 : "font-display m-0 text-[24px] font-normal leading-tight"}>
              {title}
            </h2>
          </div>
          <button type="button" className={board ? `${BOARD_BUTTON} shrink-0` : BUTTON} onClick={() => closeRef.current()}>
            Close
          </button>
        </div>
        <div
          className={`min-h-0 flex-1 overflow-y-auto overflow-x-hidden ${boardDrawer ? "px-[16px] pb-[16px] pt-[28px] min-[761px]:px-[32px] min-[761px]:pb-[32px]" : "px-[16px] py-[12px]"}`}
          tabIndex={0}
          role="group"
          aria-label={`${title} content`}
        >
          {children}
        </div>
      </div>
    </div>
  );
}
