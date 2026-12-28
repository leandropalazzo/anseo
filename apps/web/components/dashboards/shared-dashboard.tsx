"use client";

import { useEffect, useState } from "react";

import { DashboardGrid, type GridWidget } from "@/components/dashboards/dashboard-grid";
import { CARD, ErrorNote, Heading } from "@/components/dashboards/ui";
import { ApiError, errorMessage, getSharedDashboard, isWithheld } from "@/lib/api/dashboards";
import type { SharedDashboardResponse } from "@/lib/dashboards/types";

export function SharedDashboard({ token }: { token: string }) {
  const [data, setData] = useState<SharedDashboardResponse | null>(null);
  const [missing, setMissing] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let active = true;
    getSharedDashboard(token)
      .then((out) => active && setData(out))
      .catch((e: unknown) => {
        if (!active) return;
        if (e instanceof ApiError && e.status === 404) setMissing(true);
        else setError(errorMessage(e));
      });
    return () => {
      active = false;
    };
  }, [token]);

  const widgets: GridWidget[] = (data?.widgets ?? []).map((w, i) => {
    const error = w.error?.code;
    const spec = isWithheld(error) ? null : w.widget;
    return {
      id: String(i),
      x: w.x,
      y: w.y,
      w: w.w,
      h: w.h,
      title: isWithheld(error) ? "Widget withheld" : w.title || spec?.title || "Widget",
      widgetType: w.widget_type,
      state: { spec, error },
    };
  });

  return (
    <main data-testid="shared-dashboard-page" className="mx-auto flex min-h-screen w-full max-w-[1200px] min-w-0 flex-col gap-[16px] px-[16px] py-[24px]">
      <Heading
        kicker="Citation Intelligence · Read-only"
        title={missing ? "Link not available" : (data?.name ?? "Shared dashboard")}
      >
        {data?.description}
      </Heading>
      {missing && (
        <p className={`${CARD} m-0 p-[16px]`} data-testid="shared-not-found">
          This share link has expired, was revoked, or does not exist. Ask the person who sent it
          for a new one.
        </p>
      )}
      {error && <ErrorNote>{error}</ErrorNote>}
      {!data && !missing && !error && <p role="status">Loading dashboard…</p>}
      {data && widgets.length === 0 && <p>This dashboard has no widgets.</p>}
      {data && widgets.length > 0 && (
        <DashboardGrid
          widgets={widgets}
          compare={data.compare.applied === "previous_period"}
          compareRequested={data.compare.requested !== "none"}
          compareMode={data.compare.requested}
          editing={false}
        />
      )}
    </main>
  );
}
