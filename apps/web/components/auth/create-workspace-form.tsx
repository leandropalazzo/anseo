"use client";

declare global {
  interface Window {
    turnstile?: { reset: (widget?: string | HTMLElement) => void };
  }
}

import { type FormEvent, useState } from "react";

import { PRIMARY_ACTION } from "@/components/auth/auth-card";

const ERROR_MESSAGES: Record<string, string> = {
  challenge_failed: "We could not verify the security check. Please try again.",
  email_not_verified: "Verify your email address before creating a workspace.",
  provisioning_disabled: "Self-serve workspace creation is currently disabled.",
  account_deactivated: "This account has been deactivated. Contact your administrator.",
  membership_removed: "Your access to this workspace was removed. Contact your administrator.",
  invitation_pending:
    "You have a pending invitation. Open the link in your invitation email to join your organization.",
  unknown_role: "Your invitation uses a role that is not recognised. Contact your organization administrator.",
  invalid_workspace_name: "Use a workspace name of 1 to 80 characters.",
  unauthenticated: "Your session has ended. Sign in again to continue.",
  rate_limited: "Too many attempts. Please wait a moment and try again.",
  service_unavailable: "Workspace creation is temporarily unavailable. Please try again shortly.",
};


export function CreateWorkspaceForm({ siteKey }: { siteKey: string }) {
  const [workspaceName, setWorkspaceName] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [submitting, setSubmitting] = useState(false);

  async function onSubmit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (submitting) return;
    setError(null);
    setSubmitting(true);

    try {
      const formData = new FormData(event.currentTarget);
      const tokenRaw = formData.get("cf-turnstile-response");
      const turnstileToken = typeof tokenRaw === "string" ? tokenRaw.trim() : "";

      const res = await fetch("/api/workspaces", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({
          workspace_name: workspaceName.trim() || undefined,
          turnstile_token: turnstileToken || undefined,
        }),
      });

      let payload: Record<string, unknown> = {};
      try {
        payload = (await res.json()) as Record<string, unknown>;
      } catch {
        // Ignore non-JSON body.
      }

      if (res.ok) {
        window.location.assign("/");
        return;
      }

      const code = typeof payload.error === "string" ? payload.error : "";
      setError(
        ERROR_MESSAGES[code] ??
          "We could not create your workspace right now. Please try again.",
      );
    } catch {
      setError("We could not reach the server. Please try again.");
    } finally {
      // Turnstile tokens are single-use: get a fresh one for the next attempt.
      window.turnstile?.reset();
      setSubmitting(false);
    }
  }

  return (
    <form
      onSubmit={onSubmit}
      className="flex flex-col gap-[12px]"
      data-testid="create-workspace-form"
    >
      <div className="flex flex-col gap-[6px]">
        <label
          htmlFor="workspace-name"
          className="text-[12px] font-medium text-[color:var(--text)]"
        >
          Workspace name <span className="text-[color:var(--text-muted)]">(optional)</span>
        </label>
        <input
          id="workspace-name"
          name="workspace_name"
          type="text"
          maxLength={80}
          value={workspaceName}
          onChange={(e) => setWorkspaceName(e.target.value)}
          placeholder="Acme Citation Intelligence"
          data-testid="workspace-name-input"
          className="h-[36px] rounded-[var(--r-md)] border border-[color:var(--border)] bg-[color:var(--bg)] px-[10px] text-[13px] text-[color:var(--text)] placeholder:text-[color:var(--text-muted)] focus:border-[color:var(--accent)] focus:outline-none"
        />
      </div>

      {error && (
        <p
          role="alert"
          data-testid="create-workspace-error"
          className="m-0 text-[13px] text-[color:var(--danger)]"
        >
          {error}
        </p>
      )}

      <div
        className="cf-turnstile min-h-[65px]"
        data-testid="turnstile-widget"
        data-sitekey={siteKey}
        data-action="create_workspace"
        data-size="flexible"
      />

      <button
        type="submit"
        disabled={submitting}
        className={PRIMARY_ACTION}
        data-testid="create-workspace-submit"
      >
        {submitting ? "Creating workspace..." : "Create workspace"}
      </button>
    </form>
  );
}
