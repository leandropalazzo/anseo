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

export const PILL =
  "inline-flex shrink-0 items-center rounded-full border border-[color:var(--border)] px-[8px] py-[1px] font-[family-name:var(--font-mono)] text-[length:var(--font-size-xs)] uppercase tracking-[0.08em] text-[color:var(--text)]";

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
    <div className="min-w-0">
      <p className={KICKER}>{kicker}</p>
      <h1 className="font-display m-0 break-words text-[36px] font-normal leading-[1.1] text-[color:var(--text)]">
        {title}
      </h1>
      {children && (
        <p className="m-0 mt-[4px] max-w-[64ch] text-[color:var(--text-muted)]">{children}</p>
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
  testId,
  drawerClassName = "max-w-[560px]",
  children,
}: {
  open: boolean;
  onClose: () => void;
  title: string;
  kicker?: string;
  variant?: "modal" | "drawer";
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
        <div className="flex items-start justify-between gap-[12px] border-b border-[color:var(--hairline)] px-[16px] py-[12px]">
          <div className="min-w-0">
            {kicker && <p className={KICKER}>{kicker}</p>}
            <h2 id={titleId} className="font-display m-0 text-[24px] font-normal leading-tight">
              {title}
            </h2>
          </div>
          <button type="button" className={BUTTON} onClick={() => closeRef.current()}>
            Close
          </button>
        </div>
        <div
          className="min-h-0 flex-1 overflow-y-auto overflow-x-hidden px-[16px] py-[12px]"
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
