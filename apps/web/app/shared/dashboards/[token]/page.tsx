import type { Metadata } from "next";

import { SharedDashboard } from "@/components/dashboards/shared-dashboard";

export const metadata: Metadata = {
  title: "Shared dashboard — Anseo Citation Intelligence",
  // The URL carries the access token.
  robots: { index: false, follow: false },
  referrer: "no-referrer",
};

export default async function SharedDashboardPage({
  params,
}: {
  params: Promise<{ token: string }>;
}) {
  const { token } = await params;
  return <SharedDashboard token={token} />;
}
