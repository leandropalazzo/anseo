"use client";

import { useEffect, useState } from "react";

import { TABLE_BLEED } from "@/components/dashboards/widgets/shared";
import { WidgetBody } from "@/components/dashboards/widgets/widget-card";

import { initialParams, ParamEditor } from "@/components/dashboards/param-editor";
import {
  BOARD_BUTTON,
  BOARD_BUTTON_PRIMARY,
  BOARD_FIELD,
  BOARD_INPUT,
  BUTTON,
  CARD,
  DASHBOARD_KICKER,
  Dialog,
  ErrorNote,
} from "@/components/dashboards/ui";
import { addWidget, errorMessage, getRecipe, runRecipe, searchRecipes } from "@/lib/api/dashboards";
import type { WidgetSpec } from "@/lib/dashboards/types";
import { pickParams, withoutComparison } from "@/lib/dashboards/filters";
import {
  WIDGET_TYPES,
  type RecipeDetail,
  type RecipeSummary,
  type WidgetParams,
  type WidgetType,
} from "@/lib/dashboards/types";

export function widgetTypeFor(chartType: string): WidgetType {
  switch (chartType) {
    case "bar":
      return "provider_bar";
    case "scatter":
      return "readiness_scatter";
    case "list":
      return "claim_gap_list";
    case "table":
      return "citation_matrix";
    case "line":
    case "area":
      return "time_series";
    default:
      return "kpi";
  }
}

export function AddWidgetDialog({
  open,
  dashboardId,
  compare = true,
  onClose,
  onAdded,
}: {
  open: boolean;
  dashboardId: string;
  /** The dashboard's compare setting, so the preview matches its widgets. */
  compare?: boolean;
  onClose: () => void;
  onAdded: () => void;
}) {
  const [recipes, setRecipes] = useState<RecipeSummary[] | null>(null);
  const [recipe, setRecipe] = useState<RecipeDetail | null>(null);
  // Null until the user picks a type; the recipe's own type applies until then.
  const [picked, setPicked] = useState<WidgetType | null>(null);
  const [title, setTitle] = useState("");
  const [params, setParams] = useState<WidgetParams>({});
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    if (!open) return undefined;
    let active = true;
    searchRecipes()
      .then((out) => active && setRecipes(out.recipes))
      .catch((e: unknown) => active && setError(errorMessage(e)));
    return () => {
      active = false;
    };
  }, [open]);

  const choose = async (recipeId: string) => {
    setError(null);
    try {
      const detail = await getRecipe(recipeId);
      setRecipe(detail);
      setTitle(detail.title);
      setParams(initialParams(detail));
    } catch (e) {
      setError(errorMessage(e));
    }
  };

  const type = picked ?? (recipe ? widgetTypeFor(recipe.output_shape.chart_type) : null);

  // Preview runs the chosen recipe with the current parameters, the same way
  // the Ask drawer previews a recipe. It never writes to the dashboard.
  // The result is keyed by the request it answers, so loading is derived and
  // the effect only sets state from the response callback.
  const [previewResult, setPreviewResult] = useState<{
    key: string;
    spec: WidgetSpec | null;
    error: string | null;
  } | null>(null);
  const [previewKey, setPreviewKey] = useState(0);

  const previewParams = recipe
    ? JSON.stringify(pickParams(Object.keys(recipe.parameter_schema.properties), params))
    : "";
  const previewRequest =
    open && recipe ? `${recipe.recipe_id}|${previewParams}|${previewKey}` : null;
  useEffect(() => {
    if (previewRequest === null || !recipe) return undefined;
    let active = true;
    const timer = setTimeout(() => {
      runRecipe(recipe.recipe_id, JSON.parse(previewParams) as WidgetParams)
        .then((spec) => {
          if (active) setPreviewResult({ key: previewRequest, spec, error: null });
        })
        .catch((e: unknown) => {
          if (active) setPreviewResult({ key: previewRequest, spec: null, error: errorMessage(e) });
        });
    }, 300);
    return () => {
      active = false;
      clearTimeout(timer);
    };
    // previewKey lets the user retry after an error.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [previewRequest]);
  const previewSettled =
    previewRequest !== null && previewResult?.key === previewRequest ? previewResult : null;
  const previewState: "idle" | "loading" | "error" =
    previewRequest === null ? "idle" : previewSettled === null ? "loading" : previewSettled.error ? "error" : "idle";
  const run = previewSettled?.spec ?? null;
  const preview = run && !compare ? withoutComparison(run) : run;
  const previewError = previewSettled?.error ?? null;

  const close = () => {
    setPicked(null);
    setRecipe(null);
    setError(null);
    setPreviewResult(null);
    onClose();
  };

  const submit = async () => {
    if (!recipe || !type) return;
    setBusy(true);
    setError(null);
    try {
      await addWidget(dashboardId, {
        recipe_id: recipe.recipe_id,
        recipe_version: recipe.version,
        widget_type: type,
        title: title.trim() || recipe.title,
        params: pickParams(Object.keys(recipe.parameter_schema.properties), params),
        ...(type === "kpi" ? { w: 4, h: 2 } : { w: 6, h: 4 }),
      });
      onAdded();
      close();
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setBusy(false);
    }
  };

  return (
    <Dialog
      open={open}
      onClose={close}
      title="Ask a question of your data"
      kicker="Add panel"
      variant="drawer"
      board
      drawerClassName="max-w-[640px]"
      testId="add-widget-dialog"
    >
      <div className="flex flex-col gap-[28px]">
        {error && !recipe && <ErrorNote>{error}</ErrorNote>}
        <fieldset className="m-0 min-w-0 border-0 p-0">
          <legend className={`${DASHBOARD_KICKER} mb-[12px]`}>1 · Widget catalog</legend>
          <div className="grid grid-cols-2 gap-[8px] sm:grid-cols-3">
            {WIDGET_TYPES.map((option) => {
              const on = type === option.type;
              return (
                <label
                  key={option.type}
                  // The board's tile is a button, whose line height is the font's
                  // own ("normal"), so a two-line hint keeps the tile compact.
                  className={`relative flex min-h-[72px] min-w-0 flex-col gap-[4px] rounded-[var(--radius)] border p-[12px] leading-[normal] focus-within:outline focus-within:outline-2 focus-within:outline-[color:var(--accent)] ${on ? "border-[color:var(--accent)] bg-[color:var(--accent-soft)]" : "border-[color:var(--border)] bg-[color:var(--bg-elev)]"}`}
                >
                  {/* Covers the tile, so the whole tile selects the radio. */}
                  <input
                    type="radio"
                    name="widget-type"
                    className="absolute inset-0 m-0 h-full w-full cursor-pointer opacity-0"
                    checked={on}
                    onChange={() => setPicked(option.type)}
                  />
                  <span className="text-[13px] font-semibold">{option.label}</span>
                  <span className={`text-[12px] ${on ? "text-[color:var(--text)]" : "text-[color:var(--text-muted)]"}`}>{option.hint}</span>
                </label>
              );
            })}
          </div>
        </fieldset>
        <div className="flex flex-col gap-[12px]">
          <p className={DASHBOARD_KICKER}>Governed recipe</p>
          {recipes === null && !error && <p role="status">Loading recipes…</p>}
          {recipes?.length === 0 && <p>No governed recipes are available.</p>}
          <ul className="m-0 flex list-none flex-col gap-[4px] p-0">
            {recipes?.map((r) => (
              <li key={r.recipe_id}>
                <button
                  type="button"
                  aria-pressed={recipe?.recipe_id === r.recipe_id}
                  className={`${BUTTON} w-full !justify-start text-left ${recipe?.recipe_id === r.recipe_id ? "!border-[color:var(--accent)] !bg-[color:var(--accent-soft)]" : ""}`}
                  onClick={() => void choose(r.recipe_id)}
                >
                  <span>
                    <span className="block font-semibold">{r.title}</span>
                    <span className={recipe?.recipe_id === r.recipe_id ? "text-[color:var(--text)]" : "text-[color:var(--text-muted)]"}>{r.description}</span>
                  </span>
                </button>
              </li>
            ))}
          </ul>
        </div>
        <form
          className="flex flex-col gap-[28px]"
          onSubmit={(event) => {
            event.preventDefault();
            void submit();
          }}
        >
          <section className="flex flex-col gap-[12px]">
            <p className={DASHBOARD_KICKER}>2 · Query builder</p>
            {recipe ? (
              <>
                <label className={BOARD_FIELD}>
                  Widget title
                  <input className={BOARD_INPUT} value={title} maxLength={120} onChange={(e) => setTitle(e.target.value)} />
                </label>
                <ParamEditor recipe={recipe} value={params} onChange={setParams} board />
              </>
            ) : (
              <p className="m-0 text-[color:var(--text-muted)]">Choose a governed recipe to set its parameters.</p>
            )}
          </section>
          <section aria-label="Preview" data-testid="add-widget-preview" className="flex min-w-0 flex-col gap-[12px]">
            <p className={DASHBOARD_KICKER}>3 · Preview</p>
            <div className={`${CARD} flex min-w-0 flex-col gap-[14px] p-[20px]`}>
              {!recipe && <p className="m-0 text-[color:var(--text-muted)]">The preview appears once you choose a recipe.</p>}
              {recipe && <h3 className="m-0 break-words font-[family-name:var(--font-body)] text-[15px] font-semibold leading-[1.35]">{title.trim() || recipe.title}</h3>}
              {previewState === "loading" && <p role="status" className="m-0 text-[color:var(--text-muted)]">Loading preview…</p>}
              {previewState === "error" && (
                <div className="flex flex-col items-start gap-[6px]">
                  <ErrorNote>{previewError}</ErrorNote>
                  <button type="button" className={BUTTON} onClick={() => setPreviewKey((k) => k + 1)}>
                    Retry preview
                  </button>
                </div>
              )}
              {preview && previewState !== "loading" && (
                <div data-testid="add-widget-preview-body" {...TABLE_BLEED} className="min-w-0">
                  <WidgetBody widgetType={type ?? widgetTypeFor(preview.chart_type)} state={{ spec: preview }} compare={compare} title={title.trim() || recipe?.title} />
                </div>
              )}
            </div>
          </section>
          {recipe && error && <ErrorNote>{error}</ErrorNote>}
          <div className="flex flex-wrap gap-[8px]">
            {recipe && (
              <button type="submit" className={BOARD_BUTTON_PRIMARY} disabled={busy}>
                {busy ? "Adding…" : "Add to dashboard"}
              </button>
            )}
            <button type="button" className={BOARD_BUTTON} onClick={close}>
              Cancel
            </button>
          </div>
        </form>
      </div>
    </Dialog>
  );
}
