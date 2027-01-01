import Link from "next/link";

import { Card } from "@/components/ui/card";
import { PageHeader } from "@/components/ui/page-header";

/** A screen that exists only in self-host deployments (Story 66.2, AC8b/AC8c). */
export function NotAvailable({ title }: { title: string }) {
  return (
    <section data-testid="not-available" className="flex flex-col gap-[8px]">
      <PageHeader title={title} />
      <Card>
        <p className="m-0 text-[length:var(--font-size-sm)] text-[color:var(--text-muted)]">
          This screen is not available in the hosted product.
        </p>
        <Link href="/" className="text-[length:var(--font-size-sm)] text-[color:var(--text)] underline">
          Go to Overview
        </Link>
      </Card>
    </section>
  );
}
