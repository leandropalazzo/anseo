"use client";

// Hosted project provider keys screen (Story 66.7). Your own provider keys are
// an Agency and Enterprise feature: on other plans the API refuses the list
// itself, and the screen explains managed credits and offers no form.
//
// A key is write-only. It lives in this form until it is sent, and only the
// `key_hint` the API returns is ever shown again.

import { useEffect, useRef, useState } from "react";

import { Button } from "@/components/ui/button";
import { Card } from "@/components/ui/card";
import type { SettingsAccess } from "@/lib/settings/access";
import { BYOK_PLAN_CODE, explain, formatDate, isRoleRefusal, settingsFetch } from "@/lib/settings/client";

import { bodyText, Field, fieldClass, maskedHint, Note } from "./hosted-shared";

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
  | { kind: "ready"; keys: KeyEntry[] }
  | { kind: "managed" }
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

async function readKeys(projectId: string): Promise<Keys> {
  const result = await settingsFetch<{ keys?: KeyEntry[] }>(keysPath(projectId));
  if (result.ok) return { kind: "ready", keys: result.data?.keys ?? [] };
  if (result.code === BYOK_PLAN_CODE) return { kind: "managed" };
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
  const [confirming, setConfirming] = useState<string | null>(null);
  const [saved, setSaved] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const secretInput = useRef<HTMLInputElement>(null);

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
      setProjectId(current?.project_id ?? null);
    });
    return () => {
      cancelled = true;
    };
  }, []);

  useEffect(() => {
    if (!projectId) return;
    let cancelled = false;
    readKeys(projectId).then((next) => {
      if (!cancelled) setKeys(next);
    });
    return () => {
      cancelled = true;
    };
  }, [projectId]);

  function chooseProject(next: string) {
    setKeys({ kind: "loading" });
    setProjectId(next);
    setSecret("");
    setSaved(null);
    setError(null);
    setConfirming(null);
  }

  async function save() {
    if (!projectId) return;
    setBusy("save");
    setSaved(null);
    setError(null);
    const result = await settingsFetch<KeyEntry>(keysPath(projectId), {
      method: "POST",
      body: { provider, api_key: secret },
    });
    // The secret leaves this screen whether or not it was accepted.
    setSecret("");
    if (result.ok) {
      setSaved(`Saved. ${providerLabel(provider)} key ${maskedHint(result.data?.key_hint)} is stored for this project.`);
      setKeys(await readKeys(projectId));
    } else {
      setError(explain(result));
    }
    setBusy(null);
  }

  async function remove(entry: KeyEntry) {
    if (!projectId) return;
    setBusy(entry.id);
    setSaved(null);
    setError(null);
    const query = new URLSearchParams({ provider: entry.provider });
    if (entry.project_id === null) query.set("scope", "organization");
    const result = await settingsFetch<null>(`${keysPath(projectId)}?${query.toString()}`, { method: "DELETE" });
    setConfirming(null);
    if (result.ok) {
      setSaved(`Removed the ${providerLabel(entry.provider)} key.`);
      setKeys(await readKeys(projectId));
    } else {
      setError(explain(result));
    }
    setBusy(null);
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
  const replacing = stored.some((entry) => entry.provider === provider && entry.project_id !== null);
  /** An organization-wide key can only be removed with `org.update`. */
  const canRemove = (entry: KeyEntry) => access.keyRevoke && (entry.project_id !== null || access.orgUpdate);

  return (
    <div className="flex flex-col gap-[16px]" data-testid="hosted-provider-keys">
      <Card eyebrow="Citation Intelligence" title="Project provider keys">
        <div className="flex flex-col gap-[12px]">
          <div className="max-w-[320px]">
            <Field label="Project">
              <select
                className={fieldClass}
                value={projectId}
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
          {keys.kind === "managed" && (
            <div className="flex flex-col gap-[6px]" data-testid="provider-keys-managed">
              <p className="m-0 text-[length:var(--font-size-base)] text-[color:var(--text)]">
                This workspace runs on managed credits.
              </p>
              <p className={bodyText}>
                Runs use provider access that is included and paid for with Run Credits, so there is no key to add
                here. Using your own provider keys is available on the Agency and Enterprise plans.
              </p>
            </div>
          )}
          {keys.kind === "ready" && stored.length === 0 && (
            <Note testId="provider-keys-none">
              No provider key is stored for this project. Runs use managed provider access.
            </Note>
          )}
          {keys.kind === "ready" && stored.length > 0 && (
            <ul className="m-0 flex list-none flex-col p-0" data-testid="provider-keys-list">
              {stored.map((entry) => (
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
                    {access.keyCreate && entry.project_id !== null && confirming !== entry.id && (
                      <Button
                        size="sm"
                        disabled={busy !== null}
                        onClick={() => rotate(entry)}
                        aria-label={`Rotate the ${providerLabel(entry.provider)} key`}
                      >
                        Rotate
                      </Button>
                    )}
                    {canRemove(entry) && confirming !== entry.id && (
                      <Button
                        size="sm"
                        variant="ghost"
                        disabled={busy !== null}
                        onClick={() => setConfirming(entry.id)}
                        aria-label={`Remove the ${providerLabel(entry.provider)} key`}
                      >
                        Remove
                      </Button>
                    )}
                    {confirming === entry.id && (
                      <>
                        <Button
                          size="sm"
                          variant="danger"
                          disabled={busy !== null}
                          onClick={() => remove(entry)}
                          aria-label={`Confirm removal of the ${providerLabel(entry.provider)} key`}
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
              ))}
            </ul>
          )}
          {keys.kind === "ready" && !access.keyCreate && !access.keyRevoke && (
            <Note testId="provider-keys-read-only">
              You can see which keys are stored but not change them. An Owner, Admin or Operator can.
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

      {keys.kind === "ready" && access.keyCreate && (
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
