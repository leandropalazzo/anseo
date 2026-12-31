"use client";

import { useState } from "react";

import { BOARD_BUTTON, BOARD_BUTTON_PRIMARY, BOARD_FIELD, BOARD_INPUT, ErrorNote } from "@/components/dashboards/ui";
import { providerColor, providerLabel } from "@/components/dashboards/widgets/shared";
import {
  filtersEqual,
  presetOf,
  PROVIDERS,
  startDate,
  windowBetween,
  type DatePreset,
} from "@/lib/dashboards/filters";
import { COMPARES, type Compare, type GlobalFilters } from "@/lib/dashboards/types";

const today = () => new Date().toISOString().slice(0, 10);

const COMPARE_LABELS: Readonly<Record<Compare, string>> = {
  previous_period: "Previous period",
  none: "No comparison",
};

export function GlobalFilterBar({
  value,
  saved,
  canSave,
  saving = false,
  error,
  onRetryError,
  onChange,
  onSave,
}: {
  value: GlobalFilters;
  saved: GlobalFilters;
  canSave: boolean;
  saving?: boolean;
  /** Server validation message for the last save or refresh. */
  error?: string | null;
  onRetryError?: () => void;
  onChange: (filters: GlobalFilters) => void;
  onSave: () => void;
}) {
  const [custom, setCustom] = useState(false);
  const [range, setRange] = useState<{ start: string; end: string }>(() => {
    const end = value.end_date ?? today();
    return { end, start: startDate(end, value.window_days ?? 30) };
  });
  const [rangeError, setRangeError] = useState(false);
  const [domain, setDomain] = useState(value.domain ?? "");
  const [seenDomain, setSeenDomain] = useState(value.domain);
  if (seenDomain !== value.domain) {
    setSeenDomain(value.domain);
    setDomain(value.domain ?? "");
  }
  const preset: DatePreset = custom ? "custom" : presetOf(value);

  const choosePreset = (next: DatePreset) => {
    setRangeError(false);
    setCustom(next === "custom");
    if (next === "custom") return;
    const filters: GlobalFilters = { ...value };
    delete filters.end_date;
    if (next === "default") delete filters.window_days;
    else filters.window_days = Number.parseInt(next, 10);
    onChange(filters);
  };

  const applyRange = () => {
    const days = windowBetween(range.start, range.end);
    setRangeError(days === null);
    if (days !== null) onChange({ ...value, window_days: days, end_date: range.end });
  };

  const applyDomain = () => {
    const filters: GlobalFilters = { ...value };
    if (domain.trim()) filters.domain = domain.trim();
    else delete filters.domain;
    if (filters.domain !== value.domain) onChange(filters);
  };

  const toggleProvider = (provider: string) => {
    const current = value.providers ?? [];
    const next = current.includes(provider)
      ? current.filter((p) => p !== provider)
      : [...current, provider];
    const filters: GlobalFilters = { ...value };
    if (next.length > 0) filters.providers = next;
    else delete filters.providers;
    onChange(filters);
  };

  return (
    // The board puts 20 px between filter controls.
    <section aria-label="Global filters" className="flex min-w-0 flex-col gap-[20px]">
      <div data-testid="filter-controls" className="flex flex-wrap items-end gap-[20px]">
        <div role="group" aria-label="Date range" className={BOARD_FIELD}>
          <span>Date range</span>
          <div className="flex flex-wrap gap-[8px]">
          {(["default", "7d", "30d", "90d", "custom"] as const).map((option) => (
            <button
              key={option}
              type="button"
              aria-pressed={preset === option}
              className={preset === option ? BOARD_BUTTON_PRIMARY : BOARD_BUTTON}
              onClick={() => choosePreset(option)}
            >
              {option === "default" ? "Widget default" : option === "custom" ? "Custom" : option}
            </button>
          ))}
          </div>
        </div>
        {preset === "custom" && (
          <div className="flex flex-wrap items-end gap-[8px]">
            <label className={BOARD_FIELD}>
              Start date
              <input type="date" className={BOARD_INPUT} value={range.start} onChange={(e) => setRange({ ...range, start: e.target.value })} />
            </label>
            <label className={BOARD_FIELD}>
              End date
              <input type="date" className={BOARD_INPUT} value={range.end} onChange={(e) => setRange({ ...range, end: e.target.value })} />
            </label>
            <button type="button" className={BOARD_BUTTON} onClick={applyRange}>
              Apply range
            </button>
          </div>
        )}
        <form
          className="flex items-end gap-[8px]"
          onSubmit={(event) => {
            event.preventDefault();
            applyDomain();
          }}
        >
          <label className={BOARD_FIELD}>
            Domain
            <input className={BOARD_INPUT} value={domain} placeholder="example.com" onChange={(e) => setDomain(e.target.value)} onBlur={applyDomain} />
          </label>
          <button type="submit" className={BOARD_BUTTON}>
            Apply domain
          </button>
        </form>
        <label className={BOARD_FIELD}>
          Compare
          <select
            aria-label="Compare"
            className={BOARD_INPUT}
            value={value.compare ?? "previous_period"}
            onChange={(e) => onChange({ ...value, compare: e.target.value as Compare })}
          >
            {COMPARES.map((compare) => (
              <option key={compare} value={compare}>
                {COMPARE_LABELS[compare]}
              </option>
            ))}
          </select>
        </label>
      </div>
      <div role="group" aria-label="Providers" className={BOARD_FIELD}>
        <span>Provider</span>
        <div className="flex flex-wrap gap-[8px]">
        {PROVIDERS.map((provider) => {
          const on = value.providers?.includes(provider) ?? false;
          return (
            <button
              key={provider}
              type="button"
              aria-pressed={on}
              className={`${BOARD_BUTTON} ${on ? "!border-[color:var(--accent)] !bg-[color:var(--accent-soft)] font-semibold" : ""}`}
              onClick={() => toggleProvider(provider)}
            >
              <span aria-hidden style={{ color: providerColor(provider) }}>
                █
              </span>
              {providerLabel(provider)}
            </button>
          );
        })}
        </div>
      </div>
      {rangeError && <ErrorNote>The end date must be on or after the start date.</ErrorNote>}
      {error && (
        <ErrorNote>
          {error}
          {onRetryError && (
            <>
              {" "}
              <button type="button" className={BOARD_BUTTON} onClick={onRetryError}>
                Retry filters
              </button>
            </>
          )}
        </ErrorNote>
      )}
      <div className="flex flex-wrap items-center gap-[8px]">
        {canSave ? (
          <button type="button" className={BOARD_BUTTON} disabled={saving || filtersEqual(value, saved)} onClick={onSave}>
            {saving ? "Saving…" : "Save preset"}
          </button>
        ) : (
          <p className="m-0 text-[color:var(--text-muted)]">
            Filter changes apply to this session only. Your role cannot save presets.
          </p>
        )}
        {!filtersEqual(value, saved) && (
          <button
            type="button"
            className={BOARD_BUTTON}
            onClick={() => {
              setCustom(false);
              onChange(saved);
            }}
          >
            Reset to saved
          </button>
        )}
      </div>
    </section>
  );
}
