"use client";

import { useState } from "react";

import { BUTTON, BUTTON_PRIMARY, CARD, ErrorNote, INPUT, KICKER } from "@/components/dashboards/ui";
import { providerColor, providerLabel } from "@/components/dashboards/widgets/shared";
import {
  filtersEqual,
  presetOf,
  PROVIDERS,
  startDate,
  windowBetween,
  type DatePreset,
} from "@/lib/dashboards/filters";
import type { Compare, GlobalFilters } from "@/lib/dashboards/types";

const today = () => new Date().toISOString().slice(0, 10);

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
    <section aria-label="Global filters" className={`${CARD} flex min-w-0 flex-col gap-[8px] p-[12px]`}>
      <p className={KICKER}>Filters</p>
      <div className="flex flex-wrap items-end gap-[12px]">
        <div role="group" aria-label="Date range" className="flex flex-wrap gap-[4px]">
          {(["default", "7d", "30d", "90d", "custom"] as const).map((option) => (
            <button
              key={option}
              type="button"
              aria-pressed={preset === option}
              className={preset === option ? BUTTON_PRIMARY : BUTTON}
              onClick={() => choosePreset(option)}
            >
              {option === "default" ? "Widget default" : option === "custom" ? "Custom" : option}
            </button>
          ))}
        </div>
        {preset === "custom" && (
          <div className="flex flex-wrap items-end gap-[8px]">
            <label className="flex flex-col gap-[2px]">
              Start date
              <input type="date" className={INPUT} value={range.start} onChange={(e) => setRange({ ...range, start: e.target.value })} />
            </label>
            <label className="flex flex-col gap-[2px]">
              End date
              <input type="date" className={INPUT} value={range.end} onChange={(e) => setRange({ ...range, end: e.target.value })} />
            </label>
            <button type="button" className={BUTTON} onClick={applyRange}>
              Apply range
            </button>
          </div>
        )}
        <form
          className="flex items-end gap-[6px]"
          onSubmit={(event) => {
            event.preventDefault();
            applyDomain();
          }}
        >
          <label className="flex flex-col gap-[2px]">
            Domain
            <input className={INPUT} value={domain} placeholder="example.com" onChange={(e) => setDomain(e.target.value)} onBlur={applyDomain} />
          </label>
          <button type="submit" className={BUTTON}>
            Apply domain
          </button>
        </form>
        <label className="flex flex-col gap-[2px]">
          Compare
          <select
            aria-label="Compare"
            className={INPUT}
            value={value.compare ?? "previous_period"}
            onChange={(e) => onChange({ ...value, compare: e.target.value as Compare })}
          >
            <option value="none">No comparison</option>
            <option value="previous_period">Previous period</option>
            {value.compare === "previous_year" && (
              <option value="previous_year" disabled>
                Previous year (unsupported)
              </option>
            )}
          </select>
        </label>
      </div>
      <div role="group" aria-label="Providers" className="flex flex-wrap gap-[4px]">
        {PROVIDERS.map((provider) => {
          const on = value.providers?.includes(provider) ?? false;
          return (
            <button
              key={provider}
              type="button"
              aria-pressed={on}
              className={`${BUTTON} ${on ? "!border-[color:var(--accent)] !bg-[color:var(--accent-soft)] font-semibold" : ""}`}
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
      {value.compare === "previous_year" && (
        <p role="status" className="m-0 text-[color:var(--text-muted)]">
          Previous-year comparison is unsupported, so no comparison is shown. Choose No
          comparison or Previous period.
        </p>
      )}
      {rangeError && <ErrorNote>The end date must be on or after the start date.</ErrorNote>}
      {error && (
        <ErrorNote>
          {error}
          {onRetryError && (
            <>
              {" "}
              <button type="button" className={BUTTON} onClick={onRetryError}>
                Retry filters
              </button>
            </>
          )}
        </ErrorNote>
      )}
      <div className="flex flex-wrap items-center gap-[8px]">
        {canSave ? (
          <button type="button" className={BUTTON} disabled={saving || filtersEqual(value, saved)} onClick={onSave}>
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
            className={BUTTON}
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
