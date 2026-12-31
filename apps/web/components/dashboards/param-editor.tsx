"use client";

import { useId } from "react";

import { BOARD_FIELD, BOARD_INPUT, INPUT } from "@/components/dashboards/ui";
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
  board = false,
}: {
  recipe: RecipeDetail;
  value: WidgetParams;
  onChange: (params: WidgetParams) => void;
  /** The Add panel board: toggle-style choices and full-height inputs. */
  board?: boolean;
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
    <div className={board ? "grid grid-cols-1 gap-[12px] sm:grid-cols-2" : "flex flex-col gap-[8px]"}>
      {Object.entries(recipe.parameter_schema.properties)
        // The brand follows the selected project; it is never typed by hand.
        .filter(([name]) => name !== "brand_id")
        .map(([name, schema]) => {
          if (schema.type === "array") {
            const selected = Array.isArray(value[name]) ? (value[name] as string[]) : [];
            return (
              <fieldset
                key={name}
                className={
                  board
                    ? "m-0 flex flex-wrap items-center gap-[8px] border-0 p-0 sm:col-span-2 [&_legend]:contents"
                    : "m-0 border-0 p-0"
                }
                aria-labelledby={board ? `${hintId}-${name}-label` : undefined}
                aria-describedby={name === "providers" ? `${hintId}-${name}` : undefined}
              >
                {board ? (
                  <span id={hintId + "-" + name + "-label"} className="text-[12px] font-semibold">
                    {humanize(name)}
                  </span>
                ) : (
                  <legend>{humanize(name)}</legend>
                )}
                <div className={board ? "contents" : "flex flex-wrap gap-[8px]"}>
                  {(schema.items?.enum ?? []).map((option) => (
                    <label
                      key={option}
                      className={
                        board
                          ? // The board's `.btn`: tinted when off, primary when on.
                            `relative inline-flex min-h-[44px] items-center justify-center rounded-[var(--radius-sm)] border px-[16px] text-[14px] font-semibold focus-within:outline focus-within:outline-2 focus-within:outline-offset-2 focus-within:outline-[color:var(--accent)] ${selected.includes(option) ? "border-[color:var(--accent)] bg-[color:var(--accent)] text-[color:var(--accent-ink)]" : "border-[color:var(--border)] bg-[color:var(--bg-elev-2)] text-[color:var(--text)]"}`
                          : "flex items-center gap-[4px]"
                      }
                    >
                      <input
                        type="checkbox"
                        // Covers the toggle, so the whole button is the checkbox.
                        className={board ? "absolute inset-0 m-0 h-full w-full cursor-pointer opacity-0" : undefined}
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
              <label className={board ? BOARD_FIELD : "flex flex-col gap-[2px]"}>
                {name === "window_days" ? "Window (days)" : humanize(name)}
                <input
                  className={board ? BOARD_INPUT : INPUT}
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
