"use client";

import { useCallback, useEffect, useId, useState } from "react";

import { BUTTON, BUTTON_DANGER, BUTTON_PRIMARY, Dialog, ErrorNote, INPUT } from "@/components/dashboards/ui";
import { ApiError, createShareLink, errorMessage, listShareLinks, revokeShareLink } from "@/lib/api/dashboards";

import type { ShareLink } from "@/lib/dashboards/types";

export const SHARE_CONFLICT_MESSAGE =
  "The dashboard changed while the share link was being created. Try creating the link again.";

/** Only rendered for write-capable roles. */
export function ShareDialog({
  dashboardId,
  blockedReason = null,
  onClose,
}: {
  /** Null keeps the dialog closed. */
  dashboardId: string | null;
  /** Why a new link cannot be created; existing links stay listed and revocable. */
  blockedReason?: string | null;
  onClose: () => void;
}) {
  return (
    <Dialog open={dashboardId !== null} onClose={onClose} title="Share dashboard" kicker="Read-only links" testId="share-dialog">
      {dashboardId !== null && <ShareBody key={dashboardId} dashboardId={dashboardId} blockedReason={blockedReason} />}
    </Dialog>
  );
}

function ShareBody({ dashboardId, blockedReason }: { dashboardId: string; blockedReason: string | null }) {
  const reasonId = useId();
  const blocked = blockedReason !== null;
  const [links, setLinks] = useState<ShareLink[] | null>(null);
  const [days, setDays] = useState(7);
  const [url, setUrl] = useState<string | null>(null);
  const [notice, setNotice] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  const load = useCallback(
    () =>
      listShareLinks(dashboardId)
        .then(setLinks)
        .catch((e: unknown) => setError(errorMessage(e))),
    [dashboardId],
  );

  useEffect(() => {
    void load();
  }, [load]);

  const copy = async (value: string) => {
    try {
      await navigator.clipboard.writeText(value);
      setNotice("Link copied.");
    } catch {
      setNotice("Copying is not available. Select the link and copy it.");
    }
  };

  const create = async () => {
    setBusy(true);
    setError(null);
    try {
      const link = await createShareLink(dashboardId, days);
      const next = `${window.location.origin}/shared/dashboards/${link.token}`;
      setUrl(next);
      await copy(next);
      await load();
    } catch (e) {
      setError(
        e instanceof ApiError && (e.code === "share_conflict" || e.status === 409)
          ? SHARE_CONFLICT_MESSAGE
          : errorMessage(e),
      );
    } finally {
      setBusy(false);
    }
  };

  const revoke = async (linkId: string) => {
    setError(null);
    try {
      await revokeShareLink(dashboardId, linkId);
      setUrl(null);
      setNotice("Link revoked.");
      await load();
    } catch (e) {
      setError(errorMessage(e));
    }
  };

  return (
    <div className="flex flex-col gap-[12px]">
      {error && <ErrorNote>{error}</ErrorNote>}
      <p className="m-0 text-[color:var(--text-muted)]">
        Anyone with a link can view this dashboard until it expires or you revoke it.
      </p>
      <div className="flex flex-wrap items-end gap-[8px]">
        <label className="flex flex-col gap-[2px]">
          Expires after (days)
          <input type="number" min={1} max={30} disabled={blocked} className={INPUT} value={days} onChange={(e) => setDays(Number(e.target.value))} />
        </label>
        <button
          type="button"
          className={BUTTON_PRIMARY}
          disabled={busy || blocked}
          aria-describedby={blocked ? reasonId : undefined}
          onClick={() => void create()}
        >
          Create share link
        </button>
      </div>
      {blocked && (
        <p id={reasonId} className="m-0 text-[color:var(--text-muted)]">
          {blockedReason}
        </p>
      )}
      {url && (
        <div className="flex flex-col gap-[4px]">
          <label className="flex flex-col gap-[2px]">
            New link (shown only once)
            <input readOnly className={INPUT} value={url} data-testid="share-url" onFocus={(e) => e.target.select()} />
          </label>
          <button type="button" className={BUTTON} onClick={() => void copy(url)}>
            Copy link
          </button>
        </div>
      )}
      <p role="status" className="m-0">
        {notice}
      </p>
      {links === null && !error && <p role="status">Loading links…</p>}
      {links?.length === 0 && <p className="m-0">No share links yet.</p>}
      <ul className="m-0 list-none p-0">
        {links?.map((link) => (
          <li key={link.id} data-testid="share-link" className="flex flex-wrap items-center justify-between gap-[8px] border-t border-[color:var(--hairline)] py-[6px]">
            <span>
              Created {link.created_at.slice(0, 10)}, expires {link.expires_at.slice(0, 10)}{" "}
              <strong>{link.active ? "Active" : link.revoked_at ? "Revoked" : "Expired"}</strong>
            </span>
            {link.active && (
              <button type="button" className={BUTTON_DANGER} onClick={() => void revoke(link.id)}>
                Revoke
              </button>
            )}
          </li>
        ))}
      </ul>
    </div>
  );
}
