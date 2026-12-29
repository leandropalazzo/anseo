"use client";

import { useEffect, useState } from "react";

import { DashboardGrid, type GridWidget } from "@/components/dashboards/dashboard-grid";
import { BUTTON, CARD, ErrorNote, Heading } from "@/components/dashboards/ui";
import { SHARED_WITHHELD_MESSAGE } from "@/components/dashboards/widgets/widget-card";
import { ApiError, errorMessage, getSharedDashboard, isWithheld } from "@/lib/api/dashboards";
import { formatDuration } from "@/lib/dashboards/duration";
import type { SharedDashboardResponse } from "@/lib/dashboards/types";

/** Browsers fire longer timeouts immediately. */
const MAX_TIMEOUT_SECONDS = 2_147_483;

export function SharedDashboard({ token }: { token: string }) {
  const [data, setData] = useState<SharedDashboardResponse | null>(null);
  const [missing, setMissing] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [limited, setLimited] = useState<{ seconds: number | null } | null>(null);
  const [coolingDown, setCoolingDown] = useState(false);
  const [attempt, setAttempt] = useState(0);

  useEffect(() => {
    let active = true;
    getSharedDashboard(token)
      .then((out) => active && setData(out))
      .catch((e: unknown) => {
        if (!active) return;
        if (e instanceof ApiError && e.status === 404) setMissing(true);
        else if (e instanceof ApiError && e.status === 429) {
          setCoolingDown(e.retryAfterSeconds !== null);
          setLimited({ seconds: e.retryAfterSeconds });
        } else setError(errorMessage(e));
      });
    return () => {
      active = false;
    };
  }, [token, attempt]);

  // The visitor retries by hand once the wait is over; nothing retries on its own.
  useEffect(() => {
    if (!limited?.seconds) return undefined;
    const timer = setTimeout(
      () => setCoolingDown(false),
      Math.min(limited.seconds, MAX_TIMEOUT_SECONDS) * 1000,
    );
    return () => clearTimeout(timer);
  }, [limited]);

  const retry = () => {
    setLimited(null);
    setCoolingDown(false);
    setAttempt((current) => current + 1);
  };

  const widgets: GridWidget[] = (data?.widgets ?? []).map((w, i) => {
    const error = w.error?.code;
    const spec = isWithheld(error) ? null : w.widget;
    return {
      id: String(i),
      x: w.x,
      y: w.y,
      w: w.w,
      h: w.h,
      title: isWithheld(error) ? SHARED_WITHHELD_MESSAGE : w.title || spec?.title || "Widget",
      widgetType: w.widget_type,
      state: { spec, error, shared: true },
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
      {limited && (
        <div className={`${CARD} flex flex-col items-start gap-[8px] p-[16px]`} data-testid="shared-rate-limited">
          <div role="status">
            <p className="m-0 font-semibold">This dashboard is busy right now.</p>
            <p className="m-0 text-[color:var(--text-muted)]">
              {limited.seconds === null
                ? "Too many requests were made. Please try again a little later."
                : coolingDown
                  ? `Too many requests were made. You can try again in ${formatDuration(limited.seconds)}.`
                  : "You can try again now."}
            </p>
          </div>
          <button type="button" className={BUTTON} disabled={coolingDown} onClick={retry}>
            Try again
          </button>
        </div>
      )}
      {error && <ErrorNote>{error}</ErrorNote>}
      {!data && !missing && !error && !limited && <p role="status">Loading dashboard…</p>}
      {data && widgets.length === 0 && <p>This dashboard has no widgets.</p>}
      {data && widgets.length > 0 && (
        <DashboardGrid
          widgets={widgets}
          compare={data.compare.applied === "previous_period"}
          compareRequested={data.compare.requested === "previous_period"}
          editing={false}
        />
      )}
    </main>
  );
}
