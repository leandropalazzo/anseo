"use client";

// Hosted project provider keys screen (Story 66.7). Your own provider keys are
// an Agency and Enterprise feature: on other plans the screen explains managed
// credits and offers no form. Keys stored before a downgrade are still listed
// there, and can be removed, but the API does not use them.
//
// A key is write-only. It lives in this form until it is sent, and only the
// `key_hint` the API returns is ever shown again.

import { useEffect, useRef, useState } from "react";

import { Button } from "@/components/ui/button";
import { Card } from "@/components/ui/card";
import type { SettingsAccess } from "@/lib/settings/access";
import { explain, formatDate, isRoleRefusal, settingsFetch } from "@/lib/settings/client";

import { bodyText, Field, fieldClass, maskedHint, Note, useWriteGuard } from "./hosted-shared";

interface Project {
  project_id: string;
  name: string;
}

interface KeyEntry {
  id: string;
  provider: string;
  /** `null` for a key shared by the whole organization. */
  project_id: string | null;
  key_hint: string;
  updated_at: string;
}

type Projects =
  | { kind: "loading" }
  | { kind: "ready"; list: Project[] }
  | { kind: "forbidden" }
  | { kind: "error"; text: string };

type Keys =
  | { kind: "loading" }
  /** `usable` is false when the plan does not include own keys. */
  | { kind: "ready"; keys: KeyEntry[]; usable: boolean }
  | { kind: "forbidden" }
  | { kind: "error"; text: string };

/** The providers POST .../providers/byo-key accepts. */
const PROVIDERS: ReadonlyArray<readonly [string, string]> = [
  ["openai", "OpenAI"],
  ["anthropic", "Anthropic"],
  ["gemini", "Google Gemini"],
  ["perplexity", "Perplexity"],
  ["grok", "xAI Grok"],
  ["mistral", "Mistral"],
  ["openrouter", "OpenRouter"],
];

const providerLabel = (id: string): string => PROVIDERS.find(([value]) => value === id)?.[1] ?? id;

const keysPath = (projectId: string) => `/api/projects/${encodeURIComponent(projectId)}/providers/byo-key`;

/** A removal the user was asked to confirm: one key in one project. */
interface Removal {
  projectId: string;
  projectName: string;
  entry: KeyEntry;
}

/** What a removal takes the key away from, in words. */
const removalScope = (entry: KeyEntry, projectName: string): string =>
  entry.project_id === null ? "all projects in this organization" : `the project ${projectName}`;

async function readKeys(projectId: string): Promise<Keys> {
  const result = await settingsFetch<{ keys?: KeyEntry[]; usable_on_plan?: boolean }>(keysPath(projectId));
  if (result.ok) {
    return { kind: "ready", keys: result.data?.keys ?? [], usable: result.data?.usable_on_plan !== false };
  }
  if (isRoleRefusal(result)) return { kind: "forbidden" };
  return { kind: "error", text: explain(result) };
}

export function HostedProviderKeysSection({ access }: { access: SettingsAccess }) {
  const [projects, setProjects] = useState<Projects>({ kind: "loading" });
  const [projectId, setProjectId] = useState<string | null>(null);
  const [keys, setKeys] = useState<Keys>({ kind: "loading" });
  const [provider, setProvider] = useState(PROVIDERS[0][0]);
  const [secret, setSecret] = useState("");
  const [busy, setBusy] = useState<string | null>(null);
  // A removal waiting for its confirmation: the exact project and key it names.
  const [confirming, setConfirming] = useState<Removal | null>(null);
  const [saved, setSaved] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const secretInput = useRef<HTMLInputElement>(null);
  const guard = useWriteGuard();
  // The project on screen right now. A write that is still running reads this,
  // not the id it started with, to learn whether its result is still wanted.
  const onScreen = useRef<string | null>(null);
  // Counts key reads, so that only the newest one is ever shown.
  const reads = useRef(0);

  useEffect(() => {
    let cancelled = false;
    Promise.all([
      settingsFetch<{ projects?: Project[] }>("/api/projects"),
      settingsFetch<{ name?: string | null }>("/api/projects/select"),
    ]).then(([listed, selected]) => {
      if (cancelled) return;
      if (!listed.ok) {
        setProjects(isRoleRefusal(listed) ? { kind: "forbidden" } : { kind: "error", text: explain(listed) });
        return;
      }
      const list = (listed.data?.projects ?? []).filter((project) => project.project_id);
      setProjects({ kind: "ready", list });
      // Start on the project selected in the header, when there is one.
      const current = list.find((project) => project.name === selected.data?.name) ?? list[0];
      onScreen.current = current?.project_id ?? null;
      setProjectId(onScreen.current);
    });
    return () => {
      cancelled = true;
    };
  }, []);

  useEffect(() => {
    if (!projectId) return;
    let cancelled = false;
    const turn = ++reads.current;
    readKeys(projectId).then((next) => {
      if (!cancelled && turn === reads.current) setKeys(next);
    });
    return () => {
      cancelled = true;
    };
  }, [projectId]);

  function chooseProject(next: string) {
    onScreen.current = next;
    setKeys({ kind: "loading" });
    setProjectId(next);
    setSecret("");
    setSaved(null);
    setError(null);
    setConfirming(null);
  }

  /** Whether a result for `target` still belongs on the screen. */
  const stillShown = (target: string) => guard.shown() && onScreen.current === target;

  /** Read the keys again after a write, unless the screen has moved on. */
  async function refresh(target: string) {
    const turn = ++reads.current;
    const next = await readKeys(target);
    if (stillShown(target) && turn === reads.current) setKeys(next);
  }

  async function save() {
    const target = projectId;
    const chosen = provider;
    const key = secret;
    if (!target || key.trim() === "" || !guard.begin()) return;
    setBusy("save");
    setSaved(null);
    setError(null);
    setConfirming(null);
    // The secret leaves this screen as it is sent, whether or not it is accepted.
    setSecret("");
    try {
      const result = await settingsFetch<KeyEntry>(keysPath(target), {
        method: "POST",
        body: { provider: chosen, api_key: key },
      });
      // Another project is on screen by now: this answer is not about it.
      if (!stillShown(target)) return;
      if (result.ok) {
        setSaved(`Saved. ${providerLabel(chosen)} key ${maskedHint(result.data?.key_hint)} is stored for this project.`);
        await refresh(target);
      } else {
        setError(explain(result));
      }
    } finally {
      guard.end();
      if (guard.shown()) setBusy(null);
    }
  }

  /** Remove exactly the key the confirmation named, from the project it named. */
  async function remove(removal: Removal) {
    const { projectId: target, projectName, entry } = removal;
    if (!guard.begin()) return;
    setBusy(entry.id);
    setSaved(null);
    setError(null);
    try {
      const query = new URLSearchParams({ provider: entry.provider });
      if (entry.project_id === null) query.set("scope", "organization");
      const result = await settingsFetch<null>(`${keysPath(target)}?${query.toString()}`, { method: "DELETE" });
      if (!stillShown(target)) return;
      setConfirming(null);
      if (result.ok) {
        setSaved(`Removed the ${providerLabel(entry.provider)} key from ${removalScope(entry, projectName)}.`);
        await refresh(target);
      } else {
        setError(explain(result));
      }
    } finally {
      guard.end();
      if (guard.shown()) setBusy(null);
    }
  }

  function rotate(entry: KeyEntry) {
    setProvider(entry.provider);
    setSaved(null);
    setError(null);
    secretInput.current?.focus();
  }

  if (projects.kind === "loading") {
    return (
      <Card eyebrow="Citation Intelligence" title="Project provider keys">
        <Note testId="provider-keys-loading">Loading projects…</Note>
      </Card>
    );
  }
  if (projects.kind === "forbidden") {
    return (
      <Card eyebrow="Citation Intelligence" title="Project provider keys">
        <Note testId="provider-keys-forbidden">Your role does not include project provider keys.</Note>
      </Card>
    );
  }
  if (projects.kind === "error") {
    return (
      <Card eyebrow="Citation Intelligence" title="Project provider keys">
        <Note tone="error" testId="provider-keys-error">
          Projects could not be loaded. {projects.text}
        </Note>
      </Card>
    );
  }
  if (projects.list.length === 0 || !projectId) {
    return (
      <Card eyebrow="Citation Intelligence" title="Project provider keys">
        <Note testId="provider-keys-empty">
          This organization has no project yet. Create one under Projects first.
        </Note>
      </Card>
    );
  }

  const stored = keys.kind === "ready" ? keys.keys : [];
  const usable = keys.kind === "ready" && keys.usable;
  const unusable = keys.kind === "ready" && !keys.usable;
  const replacing = stored.some((entry) => entry.provider === provider && entry.project_id !== null);
  /** An organization-wide key can only be removed with `org.update`. */
  const canRemove = (entry: KeyEntry) => access.keyRevoke && (entry.project_id !== null || access.orgUpdate);
  const projectName = projects.list.find((project) => project.project_id === projectId)?.name ?? projectId;
  /** The removal being confirmed, when it is for this row of the project on screen. */
  const removalOf = (entry: KeyEntry): Removal | null =>
    confirming && confirming.projectId === projectId && confirming.entry.id === entry.id ? confirming : null;

  return (
    <div className="flex flex-col gap-[16px]" data-testid="hosted-provider-keys">
      <Card eyebrow="Citation Intelligence" title="Project provider keys">
        <div className="flex flex-col gap-[12px]">
          <div className="max-w-[320px]">
            <Field label="Project">
              <select
                className={fieldClass}
                value={projectId}
                // A write is for the project it started on: it finishes first.
                disabled={busy !== null}
                onChange={(event) => chooseProject(event.target.value)}
                data-testid="provider-keys-project"
              >
                {projects.list.map((project) => (
                  <option key={project.project_id} value={project.project_id}>
                    {project.name}
                  </option>
                ))}
              </select>
            </Field>
          </div>

          {keys.kind === "loading" && <Note testId="provider-keys-loading">Loading keys…</Note>}
          {keys.kind === "forbidden" && (
            <Note testId="provider-keys-forbidden">
              Your role does not include provider keys for this project.
            </Note>
          )}
          {keys.kind === "error" && (
            <Note tone="error" testId="provider-keys-error">
              Keys could not be loaded. {keys.text}
            </Note>
          )}
          {unusable && (
            <div className="flex flex-col gap-[6px]" data-testid="provider-keys-managed">
              <p className="m-0 text-[length:var(--font-size-base)] text-[color:var(--text)]">
                This plan uses managed credits.
              </p>
              <p className={bodyText}>
                Runs use provider access that is included and paid for with Run Credits, so there is no key to add
                here. Using your own provider keys is available on the Agency and Enterprise plans.
              </p>
            </div>
          )}
          {unusable && stored.length > 0 && (
            <Note testId="provider-keys-unused">
              These keys are stored but not used on the current plan. While a key is stored, runs with its provider can
              fail.
            </Note>
          )}
          {usable && stored.length === 0 && (
            <Note testId="provider-keys-none">
              No provider key is stored for this project. Runs use managed provider access.
            </Note>
          )}
          {stored.length > 0 && (
            <ul className="m-0 flex list-none flex-col p-0" data-testid="provider-keys-list">
              {stored.map((entry) => {
                const removal = removalOf(entry);
                return (
                <li
                  key={entry.id}
                  className="flex flex-wrap items-center justify-between gap-[8px] border-b border-[color:var(--hairline)] py-[10px] last:border-b-0"
                  data-testid={`provider-key-${entry.provider}`}
                >
                  <div className="min-w-0">
                    <div className="text-[length:var(--font-size-sm)] text-[color:var(--text)]">
                      {providerLabel(entry.provider)}
                      {entry.project_id === null && " · all projects in this organization"}
                    </div>
                    <div className="font-[family-name:var(--font-mono)] text-[length:var(--font-size-xs)] text-[color:var(--text-muted)]">
                      {maskedHint(entry.key_hint)}
                      {formatDate(entry.updated_at) && ` · updated ${formatDate(entry.updated_at)}`}
                    </div>
                  </div>
                  <div className="flex flex-wrap items-center gap-[6px]">
                    {usable && access.keyCreate && entry.project_id !== null && !removal && (
                      <Button
                        size="sm"
                        disabled={busy !== null}
                        onClick={() => rotate(entry)}
                        aria-label={`Rotate the ${providerLabel(entry.provider)} key`}
                      >
                        Rotate
                      </Button>
                    )}
                    {canRemove(entry) && !removal && (
                      <Button
                        size="sm"
                        variant="ghost"
                        disabled={busy !== null}
                        onClick={() => setConfirming({ projectId, projectName, entry })}
                        aria-label={`Remove the ${providerLabel(entry.provider)} key`}
                      >
                        Remove
                      </Button>
                    )}
                    {removal && (
                      <>
                        <span
                          // A long project name without spaces wraps instead of running off a narrow screen.
                          className="min-w-0 text-[length:var(--font-size-sm)] text-[color:var(--text)] [overflow-wrap:anywhere]"
                          data-testid="provider-keys-confirm-text"
                        >
                          Remove the {providerLabel(removal.entry.provider)} key from{" "}
                          {removalScope(removal.entry, removal.projectName)}?
                        </span>
                        <Button
                          size="sm"
                          variant="danger"
                          disabled={busy !== null}
                          onClick={() => remove(removal)}
                          aria-label={`Confirm removal of the ${providerLabel(removal.entry.provider)} key from ${removalScope(removal.entry, removal.projectName)}`}
                        >
                          {busy === entry.id ? "Removing…" : "Confirm removal"}
                        </Button>
                        <Button size="sm" variant="ghost" disabled={busy !== null} onClick={() => setConfirming(null)}>
                          Cancel
                        </Button>
                      </>
                    )}
                  </div>
                </li>
                );
              })}
            </ul>
          )}
          {(usable || stored.length > 0) && !access.keyCreate && !access.keyRevoke && (
            <Note testId="provider-keys-read-only">
              You can see which keys are stored but not {usable ? "change" : "remove"} them. An Owner, Admin or Operator
              can {usable ? "change" : "remove"} a key of this project. Only an Owner or an Admin can{" "}
              {usable ? "change" : "remove"} a key for all projects in this organization.
            </Note>
          )}
          {saved && <Note testId="provider-keys-saved">{saved}</Note>}
          {error && (
            <Note tone="error" testId="provider-keys-action-error">
              {error}
            </Note>
          )}
        </div>
      </Card>

      {usable && access.keyCreate && (
        <Card title={replacing ? "Rotate a key" : "Add a key"}>
          <form
            className="flex flex-col gap-[12px]"
            onSubmit={(event) => {
              event.preventDefault();
              void save();
            }}
            data-testid="provider-keys-form"
          >
            <div className="grid gap-[12px] sm:grid-cols-2">
              <Field label="Provider">
                <select
                  className={fieldClass}
                  value={provider}
                  onChange={(event) => setProvider(event.target.value)}
                  data-testid="provider-keys-provider"
                >
                  {PROVIDERS.map(([value, label]) => (
                    <option key={value} value={value}>
                      {label}
                    </option>
                  ))}
                </select>
              </Field>
              <Field label="API key">
                <input
                  ref={secretInput}
                  type="password"
                  autoComplete="off"
                  spellCheck={false}
                  className={fieldClass}
                  value={secret}
                  onChange={(event) => setSecret(event.target.value)}
                  data-testid="provider-keys-secret"
                />
              </Field>
            </div>
            <p className={bodyText}>
              {replacing
                ? `This replaces the ${providerLabel(provider)} key stored for this project.`
                : "The key is used for this project's runs."}{" "}
              It cannot be read back after saving: only its last characters are shown.
            </p>
            <div>
              <Button
                type="submit"
                variant="primary"
                disabled={busy !== null || secret.trim() === ""}
                data-testid="provider-keys-save"
              >
                {busy === "save" ? "Saving…" : replacing ? "Replace key" : "Save key"}
              </Button>
            </div>
          </form>
        </Card>
      )}
    </div>
  );
}
