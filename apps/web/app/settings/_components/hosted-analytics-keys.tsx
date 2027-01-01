"use client";

// Hosted analytics model keys screen (Story 66.7): the model endpoint that
// answers analytics questions for this organization. Agency and Enterprise can
// set their own; other plans can use only the managed default. Owners and Admins
// change it; Operators and Viewers read it.
//
// On the other plans the API refuses the read, so this screen cannot know
// whether an endpoint from an earlier plan is still stored. While one is in use
// the API refuses every question, so the text there is written for both cases.
//
// The key is write-only. Only the metadata the API returns is shown.

import { useEffect, useState } from "react";

import { Button } from "@/components/ui/button";
import { Card } from "@/components/ui/card";
import { Pill } from "@/components/ui/pill";
import { analyticsKeyWrites, type SettingsAccess } from "@/lib/settings/access";
import { BYOK_PLAN_CODE, explain, formatDate, isRoleRefusal, settingsFetch, type ApiResult } from "@/lib/settings/client";

import { bodyText, Detail, Field, fieldClass, maskedHint, Note, useWriteGuard } from "./hosted-shared";

interface Config {
  configured?: boolean;
  base_url?: string;
  model?: string;
  key_hint?: string | null;
  use_managed_default?: boolean;
  updated_at?: string;
}

type Load =
  | { kind: "loading" }
  | { kind: "ready"; config: Config }
  | { kind: "managed" }
  | { kind: "forbidden" }
  | { kind: "error"; text: string };

const PATH = "/api/analytics/byok";

function toLoad(result: ApiResult<Config>): Load {
  if (result.ok) return { kind: "ready", config: result.data ?? { configured: false } };
  if (result.code === BYOK_PLAN_CODE) return { kind: "managed" };
  if (isRoleRefusal(result)) return { kind: "forbidden" };
  return { kind: "error", text: explain(result) };
}

export function HostedAnalyticsKeysSection({ access }: { access: SettingsAccess }) {
  const [load, setLoad] = useState<Load>({ kind: "loading" });
  const [baseUrl, setBaseUrl] = useState("");
  const [model, setModel] = useState("");
  const [secret, setSecret] = useState("");
  const [busy, setBusy] = useState<string | null>(null);
  const [confirming, setConfirming] = useState(false);
  const [saved, setSaved] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const guard = useWriteGuard();
  const may = analyticsKeyWrites(access);

  /** Show what the API holds, and start the form from it. */
  function show(next: Load) {
    setLoad(next);
    if (next.kind === "ready") {
      setBaseUrl(next.config.base_url ?? "");
      setModel(next.config.model ?? "");
    }
  }

  useEffect(() => {
    let cancelled = false;
    settingsFetch<Config>(PATH).then((result) => {
      if (cancelled) return;
      const next = toLoad(result);
      setLoad(next);
      if (next.kind === "ready") {
        setBaseUrl(next.config.base_url ?? "");
        setModel(next.config.model ?? "");
      }
    });
    return () => {
      cancelled = true;
    };
  }, []);

  /**
   * Run one write. A second one, started before the first has finished, does
   * nothing; and nothing is shown once the screen is gone.
   */
  async function write(action: string, run: () => Promise<void>) {
    if (!guard.begin()) return;
    setBusy(action);
    setSaved(null);
    setError(null);
    try {
      await run();
    } finally {
      guard.end();
      if (guard.shown()) setBusy(null);
    }
  }

  const save = () => {
    const body = { base_url: baseUrl.trim(), model: model.trim(), api_key: secret };
    if (body.base_url === "" || body.model === "" || secret.trim() === "") return Promise.resolve();
    return write("save", async () => {
      // The secret leaves this screen as it is sent, whether or not it is accepted.
      setSecret("");
      const result = await settingsFetch<Config>(PATH, { method: "POST", body });
      if (!guard.shown()) return;
      if (result.ok) {
        show(toLoad(result));
        setSaved(`Saved. Analytics questions now use this endpoint with key ${maskedHint(result.data?.key_hint)}.`);
      } else {
        setError(explain(result));
      }
    });
  };

  const remove = () =>
    write("remove", async () => {
      const result = await settingsFetch<null>(PATH, { method: "DELETE" });
      if (!guard.shown()) return;
      setConfirming(false);
      if (result.ok) {
        show({ kind: "ready", config: { configured: false } });
        setSaved("Removed. Analytics questions use the managed default model.");
      } else {
        setError(explain(result));
      }
    });

  const switchToManagedDefault = () =>
    write("default", async () => {
      const result = await settingsFetch<{ use_managed_default?: boolean }>(`${PATH}/use-managed-default`, {
        method: "POST",
      });
      if (!guard.shown()) return;
      if (result.ok) {
        // Applied to what is shown now, not to what was shown when this started.
        setLoad((shown) =>
          shown.kind === "ready" ? { kind: "ready", config: { ...shown.config, use_managed_default: true } } : shown,
        );
        setSaved("Analytics questions now use the managed default model.");
      } else {
        setError(explain(result));
      }
    });

  const title = "Analytics model keys";
  const feedback = (
    <>
      {saved && <Note testId="analytics-keys-saved">{saved}</Note>}
      {error && (
        <Note tone="error" testId="analytics-keys-action-error">
          {error}
        </Note>
      )}
    </>
  );

  if (load.kind === "loading") {
    return (
      <Card eyebrow="Citation Intelligence" title={title}>
        <Note testId="analytics-keys-loading">Loading the analytics model settings…</Note>
      </Card>
    );
  }
  if (load.kind === "forbidden") {
    return (
      <Card eyebrow="Citation Intelligence" title={title}>
        <Note testId="analytics-keys-forbidden">
          Your role cannot view the analytics model settings. Ask an Owner or an Admin of this organization.
        </Note>
      </Card>
    );
  }
  if (load.kind === "error") {
    return (
      <Card eyebrow="Citation Intelligence" title={title}>
        <Note tone="error" testId="analytics-keys-error">
          The analytics model settings could not be loaded. {load.text}
        </Note>
      </Card>
    );
  }
  if (load.kind === "managed") {
    return (
      <Card eyebrow="Citation Intelligence" title={title}>
        <div className="flex flex-col gap-[10px]" data-testid="analytics-keys-managed">
          <p className="m-0 text-[length:var(--font-size-base)] text-[color:var(--text)]">
            On this plan, analytics questions can use only the managed default model.
          </p>
          <p className={bodyText}>
            It is included in this plan, so there is no key to add here. Using your own model endpoint is available
            on the Agency and Enterprise plans.
          </p>
          <p className={bodyText} data-testid="analytics-keys-earlier-endpoint">
            If an endpoint this organization set on an earlier plan is still stored, analytics questions are refused
            until an Owner or an Admin switches to the managed default.
          </p>
          {may.useDefault && (
            <>
              <p className={bodyText} data-testid="analytics-keys-default-hint">
                If questions are refused for this reason, switch to the managed default here.
              </p>
              <div>
                <Button disabled={busy !== null} onClick={switchToManagedDefault} data-testid="analytics-keys-use-default">
                  {busy === "default" ? "Switching…" : "Use the managed default"}
                </Button>
              </div>
            </>
          )}
          {feedback}
        </div>
      </Card>
    );
  }

  const config = load.config;
  const configured = config.configured === true;
  const usingOwn = configured && config.use_managed_default !== true;
  const updated = formatDate(config.updated_at);
  const complete = baseUrl.trim() !== "" && model.trim() !== "" && secret.trim() !== "";

  return (
    <div className="flex flex-col gap-[16px]" data-testid="hosted-analytics-keys">
      <Card
        eyebrow="Citation Intelligence"
        title={title}
        action={
          <Pill tone={usingOwn ? "ok" : "neutral"} mono={false}>
            {usingOwn ? "Your endpoint is in use" : "Managed default in use"}
          </Pill>
        }
      >
        <div className="flex flex-col gap-[12px]">
          {!configured && (
            <Note testId="analytics-keys-none">
              No endpoint of your own is configured. Analytics questions use the managed default model.
            </Note>
          )}
          {configured && (
            <dl className="m-0" data-testid="analytics-keys-metadata">
              <Detail label="Endpoint">{config.base_url ?? "Not reported"}</Detail>
              <Detail label="Model">{config.model ?? "Not reported"}</Detail>
              <Detail label="Key" testId="analytics-keys-hint">
                <span className="font-[family-name:var(--font-mono)]">{maskedHint(config.key_hint)}</span>
              </Detail>
              {updated && <Detail label="Updated">{updated}</Detail>}
            </dl>
          )}
          {configured && !usingOwn && (
            <p className={bodyText}>
              The endpoint above is stored but not used.{may.set && " Save it again with its key to use it."}
            </p>
          )}
          {!may.set && !may.remove && (
            <Note testId="analytics-keys-read-only">
              You can see this configuration but not change it. An Owner or an Admin can.
            </Note>
          )}
          {configured && (may.remove || may.useDefault) && (
            <div className="flex flex-wrap items-center gap-[6px]">
              {may.useDefault && usingOwn && (
                <Button disabled={busy !== null} onClick={switchToManagedDefault} data-testid="analytics-keys-use-default">
                  {busy === "default" ? "Switching…" : "Use the managed default"}
                </Button>
              )}
              {may.remove && !confirming && (
                <Button
                  variant="ghost"
                  disabled={busy !== null}
                  onClick={() => setConfirming(true)}
                  data-testid="analytics-keys-remove"
                >
                  Remove endpoint and key
                </Button>
              )}
              {confirming && (
                <>
                  <Button
                    variant="danger"
                    disabled={busy !== null}
                    onClick={remove}
                    data-testid="analytics-keys-confirm-remove"
                  >
                    {busy === "remove" ? "Removing…" : "Confirm removal"}
                  </Button>
                  <Button variant="ghost" disabled={busy !== null} onClick={() => setConfirming(false)}>
                    Cancel
                  </Button>
                </>
              )}
            </div>
          )}
          {feedback}
        </div>
      </Card>

      {may.set && (
        <Card title={configured ? "Change the endpoint or rotate its key" : "Use your own model endpoint"}>
          <form
            className="flex flex-col gap-[12px]"
            onSubmit={(event) => {
              event.preventDefault();
              void save();
            }}
            data-testid="analytics-keys-form"
          >
            <Field label="Endpoint URL" hint="An https address ending in /v1, for an OpenAI-compatible API.">
              <input
                type="url"
                inputMode="url"
                autoComplete="off"
                spellCheck={false}
                className={fieldClass}
                value={baseUrl}
                readOnly={busy !== null}
                onChange={(event) => setBaseUrl(event.target.value)}
                data-testid="analytics-keys-base-url"
              />
            </Field>
            <div className="grid gap-[12px] sm:grid-cols-2">
              <Field label="Model">
                <input
                  type="text"
                  autoComplete="off"
                  spellCheck={false}
                  className={fieldClass}
                  value={model}
                  readOnly={busy !== null}
                  onChange={(event) => setModel(event.target.value)}
                  data-testid="analytics-keys-model"
                />
              </Field>
              <Field label="API key">
                <input
                  type="password"
                  autoComplete="off"
                  spellCheck={false}
                  className={fieldClass}
                  value={secret}
                  onChange={(event) => setSecret(event.target.value)}
                  data-testid="analytics-keys-secret"
                />
              </Field>
            </div>
            <p className={bodyText}>
              {configured ? "Saving replaces the stored endpoint, model and key. " : ""}
              The key cannot be read back after saving: only its last characters are shown.
            </p>
            <div>
              <Button
                type="submit"
                variant="primary"
                disabled={busy !== null || !complete}
                data-testid="analytics-keys-save"
              >
                {busy === "save" ? "Saving…" : configured ? "Save and replace key" : "Save endpoint"}
              </Button>
            </div>
          </form>
        </Card>
      )}
    </div>
  );
}
