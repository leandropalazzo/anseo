"use client";

import { useEffect, useMemo, useRef, useState } from "react";

import type { WidgetState } from "@/components/dashboards/widgets/widget-card";
import { ApiError, errorMessage, getRecipe, isWithheld, runRecipe } from "@/lib/api/dashboards";
import {
  filtersEqual,
  mergeParams,
  normalizeFilters,
  withoutComparison,
} from "@/lib/dashboards/filters";
import type {
  Dashboard,
  DashboardDataResponse,
  GlobalFilters,
  RecipeDetail,
} from "@/lib/dashboards/types";

interface SessionRun {
  key: string;
  states: Record<string, WidgetState>;
  error: string | null;
}

/**
 * Widget results for the current filters. Saved filters use `/data`; unsaved
 * ones re-run each governed recipe, which every role may do.
 */
export function useWidgetStates(
  dashboard: Dashboard | null,
  data: DashboardDataResponse | null,
  filters: GlobalFilters,
): { states: Record<string, WidgetState>; filterError: string | null } {
  const recipes = useRef(new Map<string, Promise<RecipeDetail>>());
  const [run, setRun] = useState<SessionRun | null>(null);

  const saved = useMemo<Record<string, WidgetState>>(
    () =>
      Object.fromEntries(
        (data?.widgets ?? []).map((w) => {
          const error = w.error?.code;
          return [w.widget_id, { spec: isWithheld(error) ? null : w.widget, error }];
        }),
      ),
    [data],
  );

  const session = dashboard !== null && !filtersEqual(filters, dashboard.global_filters);
  // Layout changes must not re-run recipes, so the key ignores positions.
  const key = session
    ? JSON.stringify([
        normalizeFilters(filters),
        dashboard.widgets.map((w) => [w.id, w.recipe_id, w.params]),
      ])
    : "";

  const latest = useRef({ dashboard, saved, filters });
  useEffect(() => {
    latest.current = { dashboard, saved, filters };
  });

  const ready = data !== null;
  useEffect(() => {
    if (!key || !ready) return undefined;
    let active = true;
    const { dashboard: current, saved: base, filters: applied } = latest.current;
    if (!current) return undefined;

    const recipeFor = (recipeId: string) => {
      let pending = recipes.current.get(recipeId);
      if (!pending) {
        pending = getRecipe(recipeId);
        recipes.current.set(recipeId, pending);
        pending.catch(() => recipes.current.delete(recipeId));
      }
      return pending;
    };

    let firstError: string | null = null;
    void Promise.all(
      current.widgets.map(async (widget): Promise<[string, WidgetState]> => {
        // Withheld stays withheld, whatever the filters.
        if (isWithheld(base[widget.id]?.error)) return [widget.id, base[widget.id]];
        const known = base[widget.id]?.spec;
        // An unregistered recipe has nothing to re-run.
        if (known?.status === "source_unavailable") return [widget.id, { spec: known }];
        try {
          const recipe = await recipeFor(widget.recipe_id);
          const accepted = Object.keys(recipe.parameter_schema.properties);
          const spec = await runRecipe(
            widget.recipe_id,
            mergeParams(accepted, widget.params, applied),
          );
          const compare = applied.compare ?? "previous_period";
          return [widget.id, { spec: compare === "previous_period" ? spec : withoutComparison(spec) }];
        } catch (e) {
          if (e instanceof ApiError && (e.status === 400 || e.status === 404)) {
            firstError ??= errorMessage(e);
          }
          const code = e instanceof ApiError ? e.code : "request_failed";
          return [widget.id, { spec: null, error: code }];
        }
      }),
    ).then((entries) => {
      if (active) setRun({ key, states: Object.fromEntries(entries), error: firstError });
    });
    return () => {
      active = false;
    };
  }, [key, ready]);

  if (!ready) return { states: {}, filterError: null };
  if (!session) return { states: saved, filterError: null };
  if (run?.key !== key) {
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
