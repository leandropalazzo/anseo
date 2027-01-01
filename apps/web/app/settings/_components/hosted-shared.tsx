"use client";

// Small pieces shared by the hosted settings screens (Story 66.7).

import { useEffect, useRef, useState, type ReactNode } from "react";

export interface WriteGuard {
  /**
   * Take the screen's one write slot. `false` when a write is already running:
   * the caller must then do nothing. The slot is taken at once, not on the
   * next render, so two clicks in the same moment cannot both pass.
   */
  begin: () => boolean;
  /** Give the slot back. */
  end: () => void;
  /** Whether the screen is still shown. A result that arrives later is dropped. */
  shown: () => boolean;
}

/**
 * One write at a time per screen, and no result applied after the screen is
 * gone. A disabled button is not enough on its own: it only takes effect after
 * the next render.
 */
export function useWriteGuard(): WriteGuard {
  const writing = useRef(false);
  const mounted = useRef(false);
  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
    };
  }, []);
  const [guard] = useState<WriteGuard>(() => ({
    begin: () => {
      if (writing.current) return false;
      writing.current = true;
      return true;
    },
    end: () => {
      writing.current = false;
    },
    shown: () => mounted.current,
  }));
  return guard;
}

/**
 * A text field or select. The strong border keeps the control's edge at 3:1
 * against the card in both themes; the hairline used for dividers does not.
 */
export const fieldClass =
  "w-full min-w-0 rounded-[6px] border border-[color:var(--border-strong)] bg-[color:var(--bg-elev)] px-[10px] py-[6px] text-[length:var(--font-size-sm)] text-[color:var(--text)]";

export const bodyText = "m-0 text-[length:var(--font-size-sm)] text-[color:var(--text-muted)]";

/** An error is announced at once; a status when the reader gets to it. */
export function Note({
  tone = "status",
  children,
  testId,
}: {
  tone?: "status" | "error";
  children: ReactNode;
  testId?: string;
}) {
  return (
    <p
      role={tone === "error" ? "alert" : "status"}
      data-testid={testId}
      className={[
        "m-0 text-[length:var(--font-size-sm)]",
        tone === "error" ? "text-[color:var(--danger)]" : "text-[color:var(--text-muted)]",
      ].join(" ")}
    >
      {children}
    </p>
  );
}

export function Field({ label, hint, children }: { label: string; hint?: string; children: ReactNode }) {
  return (
    <label className="flex min-w-0 flex-col gap-[4px] text-[length:var(--font-size-sm)] text-[color:var(--text)]">
      <span>{label}</span>
      {children}
      {hint && <span className="text-[length:var(--font-size-xs)] text-[color:var(--text-muted)]">{hint}</span>}
    </label>
  );
}

/** One labelled value in a details list. */
export function Detail({ label, children, testId }: { label: string; children: ReactNode; testId?: string }) {
  return (
    <div className="flex flex-wrap items-baseline justify-between gap-x-[16px] gap-y-[2px] border-b border-[color:var(--hairline)] py-[8px] last:border-b-0">
      <dt className="text-[length:var(--font-size-sm)] text-[color:var(--text-muted)]">{label}</dt>
      <dd
        data-testid={testId}
        className="m-0 min-w-0 break-words text-right text-[length:var(--font-size-sm)] text-[color:var(--text)]"
      >
        {children}
      </dd>
    </div>
  );
}

/** A stored secret is only ever shown as its last characters. */
export const maskedHint = (hint: string | null | undefined): string =>
  hint ? `••••${hint}` : "Stored (no hint available)";
