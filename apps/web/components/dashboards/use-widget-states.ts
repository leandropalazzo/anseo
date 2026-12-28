"use client";

import { useEffect, useMemo, useRef, useState } from "react";

import type { WidgetState } from "@/components/dashboards/widgets/widget-card";
import { errorMessage, getDashboardData, isWithheld } from "@/lib/api/dashboards";
import { filtersEqual, normalizeFilters } from "@/lib/dashboards/filters";
import type { Dashboard, DashboardDataResponse, GlobalFilters } from "@/lib/dashboards/types";

interface SessionRun {
  key: string;
  data: DashboardDataResponse;
  states: Record<string, WidgetState>;
  error: string | null;
}

function statesOf(data: DashboardDataResponse): Record<string, WidgetState> {
  return Object.fromEntries(
    data.widgets.map((w) => {
      const error = w.error?.code;
      return [w.widget_id, { spec: isWithheld(error) ? null : w.widget, error }];
    }),
  );
}

/**
 * Widget results for the current filters. Saved filters use the loaded `/data`
 * response. Unsaved session filters use one read-only `/data` override, which
 * the server validates and authorizes and never stores.
 */
export function useWidgetStates(
  dashboard: Dashboard | null,
  data: DashboardDataResponse | null,
  filters: GlobalFilters,
): { states: Record<string, WidgetState>; filterError: string | null } {
  const [run, setRun] = useState<SessionRun | null>(null);

  const saved = useMemo<Record<string, WidgetState>>(
    () => (data ? statesOf(data) : {}),
    [data],
  );

  const session = dashboard !== null && !filtersEqual(filters, dashboard.global_filters);
  const key = session
    ? JSON.stringify([dashboard.id, normalizeFilters(filters)])
    : "";

  const latest = useRef({ dashboard, filters });
  useEffect(() => {
    latest.current = { dashboard, filters };
  });

  const ready = data !== null;
  useEffect(() => {
    if (!key || !ready) return undefined;
    let active = true;
    const { dashboard: current, filters: applied } = latest.current;
    if (!current) return undefined;
    void getDashboardData(current.id, applied)
      .then((next) => {
        if (active && data) setRun({ key, data, states: statesOf(next), error: null });
      })
      .catch((e: unknown) => {
        if (!active) return;
        const message = errorMessage(e);
        const failed = Object.fromEntries(
          current.widgets.map((w) => [
            w.id,
            isWithheld(saved[w.id]?.error) ? saved[w.id] : { spec: null, error: "filter_failed" },
          ]),
        );
        if (data) setRun({ key, data, states: failed, error: message });
      });
    return () => {
      active = false;
    };
  }, [key, ready, data, saved]);

  if (!ready) return { states: {}, filterError: null };
  if (!session) return { states: saved, filterError: null };
  if (run?.key !== key || run.data !== data) {
    return {
      states: Object.fromEntries(
        dashboard.widgets.map((w) => [
          w.id,
          isWithheld(saved[w.id]?.error) ? saved[w.id] : { loading: true },
        ]),
      ),
      filterError: null,
    };
  }
  return { states: run.states, filterError: run.error };
}
