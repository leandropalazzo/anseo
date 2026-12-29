"use client";

import { useId } from "react";

import { INPUT } from "@/components/dashboards/ui";
import { humanize, providerLabel } from "@/components/dashboards/widgets/shared";
import type { RecipeDetail, WidgetParams } from "@/lib/dashboards/types";

const HINT = "m-0 text-[length:var(--font-size-sm)] text-[color:var(--text-muted)]";

/** Order-independent form of the parameters a recipe accepts, for comparison. */
export function paramsKey(recipe: RecipeDetail, params: WidgetParams): string {
  const names = Object.keys(recipe.parameter_schema.properties).sort();
  return JSON.stringify(
    names.map((name) => {
      const value = params[name];
      if (Array.isArray(value)) return [name, value.length > 0 ? [...value].sort() : null];
      return [name, value === "" || value == null ? null : value];
    }),
  );
}

/** Form fields generated from a recipe's parameter schema. */
export function ParamEditor({
  recipe,
  value,
  onChange,
}: {
  recipe: RecipeDetail;
  value: WidgetParams;
  onChange: (params: WidgetParams) => void;
}) {
  const hintId = useId();
  const set = (name: string, next: unknown) => {
    const params = { ...value };
    if (next === "" || next === undefined || (Array.isArray(next) && next.length === 0)) {
      delete params[name];
    } else {
      params[name] = next;
    }
    onChange(params);
  };

  return (
    <div className="flex flex-col gap-[8px]">
      {Object.entries(recipe.parameter_schema.properties)
        // The brand follows the selected project; it is never typed by hand.
        .filter(([name]) => name !== "brand_id")
        .map(([name, schema]) => {
          if (schema.type === "array") {
            const selected = Array.isArray(value[name]) ? (value[name] as string[]) : [];
            return (
              <fieldset
                key={name}
                className="m-0 border-0 p-0"
                aria-describedby={name === "providers" ? `${hintId}-${name}` : undefined}
              >
                <legend>{humanize(name)}</legend>
                <div className="flex flex-wrap gap-[8px]">
                  {(schema.items?.enum ?? []).map((option) => (
                    <label key={option} className="flex items-center gap-[4px]">
                      <input
                        type="checkbox"
                        checked={selected.includes(option)}
                        onChange={(e) =>
                          set(
                            name,
                            e.target.checked
                              ? [...selected, option]
                              : selected.filter((p) => p !== option),
                          )
                        }
                      />
                      {providerLabel(option)}
                    </label>
                  ))}
                </div>
                {name === "providers" && (
                  <p id={`${hintId}-${name}`} className={HINT}>
                    Select none to include all providers.
                  </p>
                )}
              </fieldset>
            );
          }
          const integer = schema.type === "integer";
          const hinted = name === "end_date";
          return (
            <div key={name} className="flex flex-col gap-[2px]">
              <label className="flex flex-col gap-[2px]">
                {name === "window_days" ? "Window (days)" : humanize(name)}
                <input
                  className={INPUT}
                  type={integer ? "number" : schema.format === "date" ? "date" : "text"}
                  min={schema.minimum}
                  max={schema.maximum}
                  placeholder={schema.default !== undefined ? String(schema.default) : undefined}
                  value={String(value[name] ?? "")}
                  aria-describedby={hinted ? `${hintId}-${name}` : undefined}
                  onChange={(e) =>
                    set(name, integer && e.target.value !== "" ? Number(e.target.value) : e.target.value)
                  }
                />
              </label>
              {hinted && (
                <p id={`${hintId}-${name}`} className={HINT}>
                  Leave blank to use today.
                </p>
              )}
            </div>
          );
        })}
    </div>
  );
}

/** Required parameters without a default get a sensible starting value. */
export function initialParams(recipe: RecipeDetail): WidgetParams {
  const params: WidgetParams = { ...recipe.defaults };
  if (recipe.parameter_schema.required.includes("window_days") && params.window_days === undefined) {
    params.window_days = 30;
  }
  return params;
}
