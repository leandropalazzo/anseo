"use client";

import { useEffect, useRef, useState } from "react";

import { widgetTypeFor } from "@/components/dashboards/add-widget-dialog";
import { initialParams, ParamEditor, paramsKey } from "@/components/dashboards/param-editor";
import { BUTTON, BUTTON_PRIMARY, CARD, Dialog, ErrorNote, INPUT, KICKER } from "@/components/dashboards/ui";
import { LineageBadge } from "@/components/dashboards/widgets/lineage-badge";
import { WidgetBody } from "@/components/dashboards/widgets/widget-card";
import {
  addWidget,
  ApiError,
  askAnalytics,
  createDashboard,
  errorMessage,
  getRecipe,
  listDashboards,
  runRecipe,
  searchRecipes,
} from "@/lib/api/dashboards";
import { formatDuration } from "@/lib/dashboards/duration";
import { pickParams } from "@/lib/dashboards/filters";
import { sanitizeText } from "@/lib/dashboards/sanitize";
import type {
  DashboardSummary,
  RecipeDetail,
  RecipeSummary,
  SuggestedRecipe,
  WidgetParams,
  WidgetSpec,
} from "@/lib/dashboards/types";

/** Used when a 429 carries no retry time. */
const FALLBACK_COOLDOWN_SECONDS = 30;
const NEW_DASHBOARD = "__new__";

interface Answer {
  status: "ok" | "no_match";
  text: string;
  matches: RecipeSummary[];
  suggestions: SuggestedRecipe[];
}

interface Selection {
  recipe: RecipeDetail;
  params: WidgetParams;
  spec: WidgetSpec | null;
  /** The parameters `spec` was produced with; later edits are not applied to it. */
  applied?: WidgetParams;
}

interface Cooldown {
  until: number;
  /** Null when the server gave no retry time. */
  seconds: number | null;
}

export function AskDrawer({
  open,
  onClose,
  canWrite,
  onPinned,
}: {
  open: boolean;
  onClose: () => void;
  canWrite: boolean;
  onPinned?: (dashboardId: string) => void;
}) {
  const [tab, setTab] = useState<"ask" | "browse">("ask");
  const [question, setQuestion] = useState("");
  const [asking, setAsking] = useState(false);
  const [answer, setAnswer] = useState<Answer | null>(null);
  const [selection, setSelection] = useState<Selection | null>(null);
  const [cooldown, setCooldown] = useState<Cooldown | null>(null);
  const [now, setNow] = useState(() => Date.now());
  const [askError, setAskError] = useState<string | null>(null);
  const [unavailable, setUnavailable] = useState(false);
  const [recipeError, setRecipeError] = useState<string | null>(null);
  const [running, setRunning] = useState(false);
  // The most recent ask, recipe selection or run wins. Older responses are dropped.
  const generation = useRef(0);
  const [pending, setPending] = useState(false);
  // The latest request that finished. The result on screen afterwards can be
  // pinned, including one kept after that request failed.
  const [settled, setSettled] = useState(0);
  const pinAllowed = useRef(false);
  useEffect(() => {
    pinAllowed.current = !pending && selection?.spec != null;
  }, [pending, selection]);

  const waiting = cooldown !== null && now < cooldown.until;
  const remaining = cooldown ? Math.max(0, Math.ceil((cooldown.until - now) / 1000)) : 0;

  // Only re-enables the button; the question is never resent automatically.
  useEffect(() => {
    if (!cooldown) return undefined;
    const timer = window.setInterval(() => {
      setNow(Date.now());
      if (Date.now() >= cooldown.until) {
        window.clearInterval(timer);
        setCooldown(null);
      }
    }, 1000);
    return () => window.clearInterval(timer);
  }, [cooldown]);

  const begin = () => {
    generation.current += 1;
    pinAllowed.current = false;
    setAsking(false);
    setRunning(false);
    setAskError(null);
    setUnavailable(false);
    setRecipeError(null);
    setPending(true);
    return generation.current;
  };

  const finish = (id: number) => {
    if (id !== generation.current) return;
    setSettled(id);
    setPending(false);
  };

  const run = async (recipe: RecipeDetail, params: WidgetParams) => {
    const id = begin();
    setRunning(true);
    // The previous result is no longer the latest request's result, so it cannot be pinned.
    setSelection({ recipe, params, spec: null });
    try {
      const spec = await runRecipe(
        recipe.recipe_id,
        pickParams(Object.keys(recipe.parameter_schema.properties), params),
      );
      if (id !== generation.current) return;
      setSelection({ recipe, params, spec, applied: params });
    } catch (e) {
      if (id === generation.current) setRecipeError(errorMessage(e));
    } finally {
      if (id === generation.current) setRunning(false);
      finish(id);
    }
  };

  const select = async (recipeId: string) => {
    const id = begin();
    setSelection(null);
    try {
      const recipe = await getRecipe(recipeId);
      if (id !== generation.current) return;
      setSelection({ recipe, params: initialParams(recipe), spec: null });
    } catch (e) {
      if (id === generation.current) setRecipeError(errorMessage(e));
    } finally {
      finish(id);
    }
  };

  const ask = async () => {
    const text = question.trim();
    if (!text || asking || waiting) return;
    const id = begin();
    setAsking(true);
    try {
      const out = await askAnalytics(text);
      if (id !== generation.current) return;
      // Ranked matches are a convenience; the answer stands without them.
      const matches = await searchRecipes(text)
        .then((r) => r.recipes.slice(0, 3))
        .catch(() => []);
      if (id !== generation.current) return;
      // Resolve this answer's recipe before replacing the screen, so a new
      // answer is never shown with the previous answer's widget or pin action.
      let nextSelection: Selection | null = null;
      let nextRecipeError: string | null = null;
      if (out.widget) {
        const spec = out.widget;
        try {
          const recipe = await getRecipe(spec.recipe_id);
          nextSelection = { recipe, params: spec.parameters, spec, applied: spec.parameters };
        } catch (e) {
          nextRecipeError = "The answer arrived, but its recipe could not be loaded. " + errorMessage(e);
        }
      }
      if (id !== generation.current) return;
      setAnswer({
        status: out.status,
        text: sanitizeText(out.answer),
        matches,
        suggestions: out.suggested_recipes,
      });
      setSelection(nextSelection);
      setRecipeError(nextRecipeError);
    } catch (e) {
      // A rate limit applies to the caller even if a newer request has started.
      if (e instanceof ApiError && e.status === 429) {
        const seconds = e.retryAfterSeconds;
        const start = Date.now();
        setNow(start);
        setCooldown({ until: start + (seconds ?? FALLBACK_COOLDOWN_SECONDS) * 1000, seconds });
      } else if (id !== generation.current) {
        return;
      } else if (e instanceof ApiError && (e.status === 502 || e.status === 503)) {
        setUnavailable(true);
      } else {
        setAskError(errorMessage(e));
      }
    } finally {
      if (id === generation.current) setAsking(false);
      finish(id);
    }
  };

  const unapplied =
    selection?.spec != null &&
    selection.applied !== undefined &&
    paramsKey(selection.recipe, selection.params) !== paramsKey(selection.recipe, selection.applied);

  const tabButton = (id: "ask" | "browse", label: string) => (
    <button type="button" aria-pressed={tab === id} className={tab === id ? BUTTON_PRIMARY : BUTTON} onClick={() => setTab(id)}>
      {label}
    </button>
  );

  return (
    <Dialog open={open} onClose={onClose} title="Ask Citation Intelligence" kicker="Governed analytics" variant="drawer" testId="ask-drawer">
      <div className="flex min-w-0 flex-col gap-[12px]">
        <p data-testid="credit-badge" className="m-0 self-start rounded-[var(--radius-sm)] border border-[color:var(--border)] bg-[color:var(--accent-soft)] px-[8px] py-[2px] font-[family-name:var(--font-mono)] text-[length:var(--font-size-sm)]">
          0 Run Credits (included fair-use)
        </p>
        <div role="group" aria-label="Mode" className="flex flex-wrap gap-[4px]">
          {tabButton("ask", "Ask a question")}
          {tabButton("browse", "Browse governed recipes")}
        </div>

        {tab === "ask" ? (
          <form
            className="flex flex-col gap-[6px]"
            onSubmit={(event) => {
              event.preventDefault();
              void ask();
            }}
          >
            <label className="flex flex-col gap-[2px]">
              Your question
              <textarea
                className={`${INPUT} resize-y`}
                rows={3}
                maxLength={2000}
                value={question}
                placeholder="How does my share of voice compare across providers?"
                onChange={(e) => setQuestion(e.target.value)}
              />
            </label>
            <button type="submit" className={`${BUTTON_PRIMARY} self-start`} disabled={asking || waiting || !question.trim()}>
              {asking ? "Asking…" : "Ask"}
            </button>
          </form>
        ) : (
          <RecipeBrowser selected={selection?.recipe.recipe_id} onSelect={(recipeId) => void select(recipeId)} />
        )}

        <div role="status" aria-live="polite">
          {waiting && (
            <div data-testid="fair-use-notice" className={`${CARD} p-[10px]`}>
              <p className="m-0 font-semibold">Your organization has reached its fair-use limit for now.</p>
              <p className="m-0">
                {cooldown?.seconds
                  ? `You can ask again in ${formatDuration(cooldown.seconds)}.`
                  : "Please try again later."}{" "}
                Your question is kept, and governed recipes still work.
              </p>
              {cooldown?.seconds && (
                <p aria-hidden className="tabular-nums m-0 font-[family-name:var(--font-mono)] text-[color:var(--text-muted)]">
                  Time left: {formatDuration(remaining)}
                </p>
              )}
            </div>
          )}
        </div>
        {unavailable && (
          <div role="status" data-testid="unavailable-notice" className={`${CARD} p-[10px]`}>
            <p className="m-0 font-semibold">Questions are unavailable right now.</p>
            <p className="m-0">You can still run any governed recipe directly.</p>
            <button type="button" className={`${BUTTON} mt-[6px]`} onClick={() => setTab("browse")}>
              Run a governed recipe
            </button>
          </div>
        )}
        {askError && <ErrorNote>{askError}</ErrorNote>}

        {answer && tab === "ask" && (
          <section aria-label="Answer" className="flex flex-col gap-[6px]">
            <p className={KICKER}>Answer</p>
            {answer.status === "no_match" ? (
              <>
                <p className="m-0 font-semibold">No governed analysis matches</p>
                <p className="m-0 text-[color:var(--text-muted)]">Try one of these recipes instead.</p>
                <RecipeChips items={answer.suggestions} onSelect={(recipeId) => void select(recipeId)} />
              </>
            ) : (
              <>
                <p data-testid="answer-text" className="m-0 whitespace-pre-wrap break-words">
                  {answer.text}
                </p>
                {answer.matches.length > 0 && (
                  <>
                    <p className="m-0 font-semibold">Matching recipes, best first</p>
                    <RecipeChips items={answer.matches} onSelect={(recipeId) => void select(recipeId)} />
                  </>
                )}
              </>
            )}
          </section>
        )}

        {recipeError && <ErrorNote>{recipeError}</ErrorNote>}

        {selection && (
          <section aria-label="Governed recipe" data-testid="recipe-panel" className={`${CARD} flex min-w-0 flex-col gap-[8px] p-[10px]`}>
            <p className={KICKER}>Governed recipe</p>
            <h3 className="font-display m-0 text-[22px] font-normal">{selection.recipe.title}</h3>
            <form
              className="flex flex-col gap-[8px]"
              onSubmit={(event) => {
                event.preventDefault();
                void run(selection.recipe, selection.params);
              }}
            >
              <ParamEditor
                recipe={selection.recipe}
                value={selection.params}
                onChange={(params) => setSelection({ ...selection, params })}
              />
              <button type="submit" className={`${BUTTON} self-start`} disabled={running}>
                {running ? "Running…" : "Run recipe"}
              </button>
              <p role="status" className={unapplied ? "m-0 font-semibold" : "sr-only"}>
                {unapplied ? "Changes not applied yet. Run the recipe to update the result." : ""}
              </p>
            </form>
            {selection.spec && (
              <>
                <div data-testid="widget-preview" className="min-w-0">
                  <WidgetBody
                    widgetType={widgetTypeFor(selection.spec.chart_type)}
                    state={{ spec: selection.spec }}
                    compare
                  />
                </div>
                <LineageBadge spec={selection.spec} />
              </>
            )}
          </section>
        )}
      </div>
      {selection?.spec && !pending && (
        <div
          data-testid="ask-drawer-footer"
          className="sticky bottom-[-12px] z-10 -mx-[16px] -mb-[12px] mt-[12px] border-t border-[color:var(--border)] bg-[color:var(--bg-elev)] px-[16px] py-[10px]"
        >
          <PinControl
            isCurrent={() => pinAllowed.current && generation.current === settled}
            key={`${selection.spec.recipe_id}-${selection.spec.provenance.executed_at}-${settled}`}
            spec={selection.spec}
            recipe={selection.recipe}
            canWrite={canWrite}
            onPinned={onPinned}
          />
        </div>
      )}
    </Dialog>
  );
}

function RecipeChips({
  items,
  onSelect,
}: {
  items: ReadonlyArray<SuggestedRecipe>;
  onSelect: (recipeId: string) => void;
}) {
  return (
    <ol className="m-0 flex list-none flex-wrap gap-[4px] p-0">
      {items.map((item) => (
        <li key={item.recipe_id}>
          <button type="button" className={BUTTON} onClick={() => onSelect(item.recipe_id)}>
            {item.title}
          </button>
        </li>
      ))}
    </ol>
  );
}

function RecipeBrowser({
  selected,
  onSelect,
}: {
  selected?: string;
  onSelect: (recipeId: string) => void;
}) {
  const [query, setQuery] = useState("");
  const [submitted, setSubmitted] = useState("");
  const [recipes, setRecipes] = useState<RecipeSummary[] | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let active = true;
    searchRecipes(submitted)
      .then((out) => {
        if (!active) return;
        setRecipes(out.recipes);
        setError(null);
      })
      .catch((e: unknown) => active && setError(errorMessage(e)));
    return () => {
      active = false;
    };
  }, [submitted]);

  return (
    <div className="flex flex-col gap-[6px]">
      <form
        className="flex flex-wrap items-end gap-[6px]"
        onSubmit={(event) => {
          event.preventDefault();
          setSubmitted(query);
        }}
      >
        <label className="flex min-w-0 flex-1 flex-col gap-[2px]">
          Search recipes
          <input className={INPUT} value={query} onChange={(e) => setQuery(e.target.value)} />
        </label>
        <button type="submit" className={BUTTON}>
          Search
        </button>
      </form>
      {error && <ErrorNote>{error}</ErrorNote>}
      {recipes === null && !error && <p role="status">Loading recipes…</p>}
      {recipes?.length === 0 && <p>No governed analysis matches.</p>}
      <ul className="m-0 flex list-none flex-col gap-[4px] p-0">
        {recipes?.map((r) => (
          <li key={r.recipe_id}>
            <button type="button" aria-pressed={selected === r.recipe_id} className={`${BUTTON} w-full !justify-start text-left`} onClick={() => onSelect(r.recipe_id)}>
              <span>
                <span className="block font-semibold">{r.title}</span>
                <span className="text-[color:var(--text-muted)]">{r.description}</span>
              </span>
            </button>
          </li>
        ))}
      </ul>
    </div>
  );
}

function PinControl({
  spec,
  recipe,
  canWrite,
  onPinned,
  isCurrent,
}: {
  spec: WidgetSpec;
  recipe: RecipeDetail;
  canWrite: boolean;
  onPinned?: (dashboardId: string) => void;
  isCurrent: () => boolean;
}) {
  const [dashboards, setDashboards] = useState<DashboardSummary[] | null>(null);
  const [target, setTarget] = useState(NEW_DASHBOARD);
  const [name, setName] = useState("");
  const [title, setTitle] = useState(spec.title);
  const [error, setError] = useState<string | null>(null);
  const [done, setDone] = useState("");
  const [busy, setBusy] = useState(false);
  const mounted = useRef(true);
  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
    };
  }, []);

  if (!canWrite) {
    return (
      <p className="m-0 text-[color:var(--text-muted)]">
        You have read-only access, so results cannot be pinned to a dashboard.
      </p>
    );
  }

  const openPicker = async () => {
    setError(null);
    setDone("");
    try {
      const out = await listDashboards();
      setDashboards(out.dashboards);
      setTarget(out.dashboards[0]?.id ?? NEW_DASHBOARD);
    } catch (e) {
      setError(errorMessage(e));
    }
  };

  const pin = async () => {
    if (!isCurrent()) {
      setError("This result is out of date. Run the recipe again before pinning it.");
      return;
    }
    setBusy(true);
    setError(null);
    try {
      let dashboardId = target;
      let dashboardName = dashboards?.find((d) => d.id === target)?.name ?? name.trim();
      if (target === NEW_DASHBOARD) {
        const created = await createDashboard({ name: name.trim() });
        dashboardId = created.id;
        dashboardName = created.name;
        // A retry must not create a second dashboard.
        setDashboards((current) => [...(current ?? []), { ...created, widget_count: 0 }]);
        setTarget(created.id);
      }
      if (!mounted.current || !isCurrent()) {
        if (mounted.current) setError("This result is out of date. Run the recipe again before pinning it.");
        return;
      }
      await addWidget(dashboardId, {
        recipe_id: spec.recipe_id,
        recipe_version: spec.recipe_version,
        widget_type: widgetTypeFor(spec.chart_type),
        title: title.trim() || spec.title,
        params: pickParams(Object.keys(recipe.parameter_schema.properties), spec.parameters),
      });
      setDashboards(null);
      setDone(`Pinned to ${dashboardName}.`);
      onPinned?.(dashboardId);
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="flex flex-col gap-[6px]">
      {dashboards === null ? (
        <button type="button" className={`${BUTTON_PRIMARY} self-start`} onClick={() => void openPicker()}>
          Pin to Dashboard
        </button>
      ) : (
        <form
          className="flex flex-col gap-[6px]"
          aria-label="Choose a dashboard"
          onSubmit={(event) => {
            event.preventDefault();
            void pin();
          }}
        >
          <label className="flex flex-col gap-[2px]">
            Dashboard
            <select aria-label="Dashboard" className={INPUT} value={target} onChange={(e) => setTarget(e.target.value)}>
              {dashboards.map((d) => (
                <option key={d.id} value={d.id}>
                  {d.name}
                </option>
              ))}
              <option value={NEW_DASHBOARD}>Create a new dashboard</option>
            </select>
          </label>
          {target === NEW_DASHBOARD && (
            <label className="flex flex-col gap-[2px]">
              New dashboard name
              <input className={INPUT} required maxLength={120} value={name} onChange={(e) => setName(e.target.value)} />
            </label>
          )}
          <label className="flex flex-col gap-[2px]">
            Widget title
            <input className={INPUT} maxLength={120} value={title} onChange={(e) => setTitle(e.target.value)} />
          </label>
          <button type="submit" className={`${BUTTON_PRIMARY} self-start`} disabled={busy || (target === NEW_DASHBOARD && !name.trim())}>
            {busy ? "Pinning…" : "Pin widget"}
          </button>
        </form>
      )}
      {error && <ErrorNote>{error}</ErrorNote>}
      <p role="status" className="m-0">
        {done}
      </p>
    </div>
  );
}
