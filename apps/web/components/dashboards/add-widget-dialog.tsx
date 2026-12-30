"use client";

import { useEffect, useState } from "react";

import { initialParams, ParamEditor } from "@/components/dashboards/param-editor";
import { BUTTON, BUTTON_PRIMARY, CARD, Dialog, ErrorNote, INPUT } from "@/components/dashboards/ui";
import { addWidget, errorMessage, getRecipe, searchRecipes } from "@/lib/api/dashboards";
import { pickParams } from "@/lib/dashboards/filters";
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
  onClose,
  onAdded,
}: {
  open: boolean;
  dashboardId: string;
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

  const close = () => {
    setPicked(null);
    setRecipe(null);
    setError(null);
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
    <Dialog open={open} onClose={close} title="Add widget" kicker="Widget library" variant="drawer" testId="add-widget-dialog">
      <div className="flex flex-col gap-[12px]">
        {error && !recipe && <ErrorNote>{error}</ErrorNote>}
        <fieldset className="m-0 border-0 p-0">
          <legend className="font-semibold">Widget type</legend>
          <div className="grid grid-cols-1 gap-[6px] sm:grid-cols-2">
            {WIDGET_TYPES.map((option) => (
              <label key={option.type} className={`${CARD} flex gap-[8px] p-[8px]`}>
                <input
                  type="radio"
                  name="widget-type"
                  checked={type === option.type}
                  onChange={() => setPicked(option.type)}
                />
                <span>
                  <span className="block font-semibold">{option.label}</span>
                  <span className="text-[color:var(--text-muted)]">{option.hint}</span>
                </span>
              </label>
            ))}
          </div>
        </fieldset>
        <div>
          <p className="m-0 font-semibold">Governed recipe</p>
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
                    <span className="text-[color:var(--text-muted)]">{r.description}</span>
                  </span>
                </button>
              </li>
            ))}
          </ul>
        </div>
        {recipe && (
          <form
            className="flex flex-col gap-[8px]"
            onSubmit={(event) => {
              event.preventDefault();
              void submit();
            }}
          >
            <label className="flex flex-col gap-[2px]">
              Widget title
              <input className={INPUT} value={title} maxLength={120} onChange={(e) => setTitle(e.target.value)} />
            </label>
            <ParamEditor recipe={recipe} value={params} onChange={setParams} />
            {error && <ErrorNote>{error}</ErrorNote>}
            <button type="submit" className={BUTTON_PRIMARY} disabled={busy}>
              {busy ? "Adding…" : "Add to dashboard"}
            </button>
          </form>
        )}
      </div>
    </Dialog>
  );
}
