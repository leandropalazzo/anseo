import type { ReactNode } from "react";

import { Logo } from "@/components/shell/logo";
import { Card } from "@/components/ui/card";

/** The centred, chrome-free frame of the sign-in screens. */
export function AuthCard({
  testId,
  title,
  children,
}: {
  testId: string;
  title: string;
  children: ReactNode;
}) {
  return (
    <main
      data-testid={testId}
      className="flex min-h-screen items-center justify-center bg-[color:var(--bg)] px-[16px] py-[32px] font-[family-name:var(--font-body)] text-[color:var(--text)]"
    >
      <div className="flex w-full max-w-[400px] flex-col gap-[16px]">
        <div className="flex items-center justify-between gap-[8px]">
          <Logo />
          <span className="label-eyebrow text-[color:var(--text-muted)]">Citation Intelligence</span>
        </div>
        <Card>
          <h1 className="m-0 mb-[12px] text-[length:24px] font-normal tracking-[var(--display-tracking)] font-[family-name:var(--font-display)]">
            {title}
          </h1>
          <div className="flex flex-col gap-[12px] text-[length:var(--font-size-sm)]">{children}</div>
        </Card>
      </div>
    </main>
  );
}

export const PRIMARY_ACTION =
  "inline-flex cursor-pointer items-center justify-center border border-[color:var(--border-strong)] bg-[color:var(--accent)] px-[12px] py-[8px] text-[length:var(--font-size-sm)] text-[color:var(--accent-ink)]";

export const SECONDARY_ACTION =
  "inline-flex cursor-pointer items-center justify-center border border-[color:var(--border-strong)] bg-transparent px-[12px] py-[8px] text-[length:var(--font-size-sm)] text-[color:var(--text)]";
