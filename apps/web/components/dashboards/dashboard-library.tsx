"use client";

import Link from "next/link";
import { useRouter } from "next/navigation";
import { useCallback, useEffect, useState } from "react";

import { AskDrawer } from "@/components/dashboards/ask-drawer";
import {
  BILLING_DENIED_NOTE,
  PERMISSIONS_UNAVAILABLE_NOTE,
  SHARE_BRAND_NOTE,
  SHARE_UNAVAILABLE_NOTE,
  shareBlockedReason,
  WRITE_UNAVAILABLE_NOTE,
} from "@/lib/dashboards/billing";
import { EditDashboardDialog } from "@/components/dashboards/edit-dashboard-dialog";
import { ShareDialog } from "@/components/dashboards/share-dialog";
import {
  BUTTON,
  BUTTON_DANGER,
  BUTTON_PRIMARY,
  CARD,
  Dialog,
  ErrorNote,
  Heading,
  INPUT,
  KICKER,
} from "@/components/dashboards/ui";
import {
  createDashboard,
  deleteDashboard,
  duplicateDashboard,
  errorMessage,
  listDashboards,
  parsePermissions,
  listTemplates,
  setDashboardPinned,
} from "@/lib/api/dashboards";
import type { DashboardSummary, DashboardTemplate } from "@/lib/dashboards/types";

export function sortDashboards(items: ReadonlyArray<DashboardSummary>): DashboardSummary[] {
  return [...items].sort(
    (a, b) =>
      Number(b.is_pinned) - Number(a.is_pinned) ||
      (b.pinned_at ?? "").localeCompare(a.pinned_at ?? "") ||
      b.updated_at.localeCompare(a.updated_at),
  );
}

export function DashboardLibrary() {
  const router = useRouter();
  const [dashboards, setDashboards] = useState<DashboardSummary[] | null>(null);
  const [templates, setTemplates] = useState<DashboardTemplate[]>([]);
  const [writable, setWritable] = useState(false);
  const [editing, setEditing] = useState<DashboardSummary | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);
  const [search, setSearch] = useState("");
  const [creating, setCreating] = useState(false);
  const [name, setName] = useState("");
  const [description, setDescription] = useState("");
  const [deleting, setDeleting] = useState<DashboardSummary | null>(null);
  const [sharing, setSharing] = useState<string | null>(null);
  const [asking, setAsking] = useState(false);
  const [busy, setBusy] = useState(false);

  const load = useCallback(
    () =>
      listDashboards()
        .then((out) => {
          setDashboards(out.dashboards);
          setWritable(out.permissions.can_write);
          setLoadError(null);
        })
        .catch((e: unknown) => setLoadError(errorMessage(e))),
    [],
  );

  useEffect(() => {
    void load();
    listTemplates()
      .then(setTemplates)
      .catch((e: unknown) => setActionError(errorMessage(e)));
  }, [load]);

  // Read-only until the server says otherwise, and again if a load fails.
  const canWrite = dashboards !== null && !loadError && writable;
  const shareLocked = (d: DashboardSummary) => {
    const permissions = parsePermissions(d.permissions);
    return canWrite && permissions.can_write && permissions.can_share !== true;
  };
  const duplicateLocked = (d: DashboardSummary) => {
    const permissions = parsePermissions(d.permissions);
    return canWrite && permissions.can_write && permissions.can_duplicate !== true;
  };
  const lockedNote = (d: DashboardSummary) => {
    const unavailable = parsePermissions(d.permissions).permissions_unavailable;
    if (duplicateLocked(d)) return unavailable ? PERMISSIONS_UNAVAILABLE_NOTE : BILLING_DENIED_NOTE;
    return unavailable ? SHARE_UNAVAILABLE_NOTE : SHARE_BRAND_NOTE;
  };
  const writeUnavailable = (dashboards ?? []).some(
    (d) => parsePermissions(d.permissions).permissions_unavailable,
  );
  const shared = dashboards?.find((d) => d.id === sharing);

  const act = async (action: () => Promise<unknown>) => {
    setBusy(true);
    setActionError(null);
    try {
      await action();
      await load();
    } catch (e) {
      setActionError(errorMessage(e));
    } finally {
      setBusy(false);
    }
  };

  const open = (body: { name?: string; description?: string; template_id?: string }) =>
    act(async () => {
      const created = await createDashboard(body);
      setCreating(false);
      router.push(`/app/dashboards/${created.id}`);
    });

  // Quota is separate from permission: the server returns 422 above this limit.
  const atLimit = (dashboards?.length ?? 0) >= 100;
  const needle = search.trim().toLowerCase();
  const shown = sortDashboards(dashboards ?? []).filter((d) =>
    `${d.name} ${d.description ?? ""}`.toLowerCase().includes(needle),
  );

  return (
    <div className="flex min-w-0 flex-col gap-[20px]" data-testid="dashboards-page">
      <div className="flex flex-wrap items-end justify-between gap-[12px]">
        <Heading kicker="Dashboard library" title="Build the view you need">
          Start from an empty canvas or a template. Pinned dashboards stay at the top of your sidebar.
        </Heading>
        <div className="flex flex-wrap gap-[8px]">
          <button type="button" className={BUTTON} onClick={() => setAsking(true)}>
            Ask Citation Intelligence
          </button>
          {canWrite && (
            <button
              type="button"
              className={BUTTON_PRIMARY}
              onClick={() => {
                setName("");
                setDescription("");
                setCreating(true);
              }}
            >
              New dashboard
            </button>
          )}
        </div>
      </div>

      {dashboards !== null && !loadError && !canWrite && (
        <p className={`${CARD} m-0 px-[12px] py-[8px]`}>
          {writeUnavailable ? WRITE_UNAVAILABLE_NOTE : "You have read-only access to these dashboards."}
        </p>
      )}
      {loadError && (
        <ErrorNote>
          {loadError}{" "}
          <button type="button" className={BUTTON} onClick={() => void load()}>
            Retry
          </button>
        </ErrorNote>
      )}
      {actionError && <ErrorNote>{actionError}</ErrorNote>}
      {canWrite && atLimit && (
        <p id="dashboard-limit-note" role="status" className={CARD + " m-0 px-[12px] py-[8px]"}>
          This organization has reached the limit of 100 dashboards. Delete a dashboard before duplicating another.
        </p>
      )}

      <section aria-label="Your dashboards" className="flex flex-col gap-[10px]">
        <p className={KICKER}>Your dashboards</p>
        <h2 className="font-display m-0 text-[24px] font-normal">Made by your team</h2>
        <label className="flex max-w-[360px] flex-col gap-[2px]">
          Search dashboards
          <input type="search" className={INPUT} value={search} onChange={(e) => setSearch(e.target.value)} />
        </label>
        {dashboards === null && !loadError && <p role="status">Loading dashboards…</p>}
        {dashboards?.length === 0 && (
          <p className={`${CARD} m-0 p-[16px]`} data-testid="dashboards-empty">
            No dashboards yet. {canWrite ? "Create one or start from a template." : ""}
          </p>
        )}
        {dashboards !== null && dashboards.length > 0 && shown.length === 0 && (
          <p className="m-0">No dashboards match your search.</p>
        )}
        <ul className="m-0 grid list-none grid-cols-1 gap-[12px] p-0 lg:grid-cols-2 xl:grid-cols-3">
          {shown.map((d) => (
            <li key={d.id} data-testid="dashboard-card" className={`${CARD} flex min-w-0 flex-col gap-[8px] p-[14px]`}>
              <p className={KICKER}>
                {d.is_pinned ? "Pinned" : "Dashboard"} · {d.widget_count}{" "}
                {d.widget_count === 1 ? "widget" : "widgets"}
              </p>
              <h3 className="font-display m-0 break-words text-[22px] font-normal">
                <Link href={`/app/dashboards/${d.id}`} className="text-[color:var(--text)] underline-offset-4 hover:underline">
                  {d.name}
                </Link>
              </h3>
              {d.description && <p className="m-0 text-[color:var(--text-muted)]">{d.description}</p>}
              {canWrite && (shareLocked(d) || duplicateLocked(d)) && (
                <p id={`billing-note-${d.id}`} role="status" className="m-0 text-[color:var(--text-muted)]">
                  {lockedNote(d)}
                </p>
              )}
              {canWrite && (
                <div className="mt-auto flex flex-wrap gap-[6px]">
                  <button type="button" className={BUTTON} aria-label={`Edit ${d.name}`} onClick={() => setEditing(d)}>
                    Edit
                  </button>
                  <button type="button" className={BUTTON} disabled={busy} aria-label={`${d.is_pinned ? "Unpin" : "Pin"} ${d.name}`} onClick={() => void act(() => setDashboardPinned(d.id, !d.is_pinned))}>
                    {d.is_pinned ? "Unpin" : "Pin"}
                  </button>
                  <button
                    type="button"
                    className={BUTTON}
                    disabled={busy || duplicateLocked(d) || atLimit}
                    aria-label={`Duplicate ${d.name}`}
                    aria-describedby={duplicateLocked(d) ? `billing-note-${d.id}` : atLimit ? "dashboard-limit-note" : undefined}
                    onClick={() => void act(() => duplicateDashboard(d.id))}
                  >
                    Duplicate
                  </button>
                  <button
                    type="button"
                    className={BUTTON}
                    aria-label={`Share ${d.name}`}
                    aria-describedby={shareLocked(d) ? `billing-note-${d.id}` : undefined}
                    onClick={() => setSharing(d.id)}
                  >
                    Share
                  </button>
                  <button type="button" className={BUTTON_DANGER} aria-label={`Delete ${d.name}`} onClick={() => setDeleting(d)}>
                    Delete
                  </button>
                </div>
              )}
            </li>
          ))}
        </ul>
      </section>

      {canWrite && templates.length > 0 && (
        <section aria-label="Start from template" className="flex flex-col gap-[10px]">
          <p className={KICKER}>Starter templates</p>
          <h2 className="font-display m-0 text-[24px] font-normal">Begin with a proven layout</h2>
          <ul className="m-0 grid list-none grid-cols-1 gap-[12px] p-0 md:grid-cols-2 xl:grid-cols-4">
            {templates.map((t) => (
              <li key={t.template_id} data-testid={`template-${t.template_id}`} className={`${CARD} flex flex-col gap-[6px] p-[14px]`}>
                <div
                  aria-hidden
                  className="mb-[6px] grid h-[84px] grid-cols-4 grid-rows-2 gap-[4px] rounded-[var(--radius-sm)] bg-[color:var(--bg-elev-2)] p-[8px]"
                >
                  <span className="rounded-[3px] border border-[color:var(--hairline)] bg-[color:var(--bg-elev)]" />
                  <span className="rounded-[3px] border border-[color:var(--hairline)] bg-[color:var(--bg-elev)]" />
                  <span className="rounded-[3px] border border-[color:var(--hairline)] bg-[color:var(--bg-elev)]" />
                  <span className="rounded-[3px] border border-[color:var(--hairline)] bg-[color:var(--bg-elev)]" />
                  <span className="col-span-2 rounded-[3px] border border-[color:var(--hairline)] bg-[color:var(--bg-elev)]" />
                  <span className="col-span-2 rounded-[3px] border border-[color:var(--hairline)] bg-[color:var(--bg-elev)]" />
                </div>
                <h3 className="font-display m-0 text-[20px] font-normal">{t.name}</h3>
                <p className="m-0 text-[color:var(--text-muted)]">{t.description}</p>
                <button type="button" className={`${BUTTON} mt-auto self-start`} disabled={busy} aria-label={`Use template ${t.name}`} onClick={() => void open({ template_id: t.template_id })}>
                  Use template
                </button>
              </li>
            ))}
          </ul>
        </section>
      )}

      <Dialog open={creating && canWrite} onClose={() => setCreating(false)} title="New dashboard" kicker="Citation Intelligence">
        <form
          className="flex flex-col gap-[8px]"
          onSubmit={(event) => {
            event.preventDefault();
            void open({ name: name.trim(), ...(description.trim() ? { description: description.trim() } : {}) });
          }}
        >
          <label className="flex flex-col gap-[2px]">
            Name
            <input className={INPUT} required maxLength={120} value={name} onChange={(e) => setName(e.target.value)} />
          </label>
          <label className="flex flex-col gap-[2px]">
            Description (optional)
            <textarea className={INPUT} maxLength={1000} value={description} onChange={(e) => setDescription(e.target.value)} />
          </label>
          {actionError && <ErrorNote>{actionError}</ErrorNote>}
          <button type="submit" className={`${BUTTON_PRIMARY} self-start`} disabled={busy || !name.trim()}>
            Create dashboard
          </button>
        </form>
      </Dialog>

      <Dialog open={deleting !== null && canWrite} onClose={() => setDeleting(null)} title="Delete dashboard?" testId="delete-dialog">
        <p className="mt-0">
          “{deleting?.name}” and its share links will stop working. This cannot be undone here.
        </p>
        <button
          type="button"
          className={BUTTON_DANGER}
          disabled={busy}
          onClick={() => {
            const target = deleting;
            if (!target) return;
            setDeleting(null);
            void act(() => deleteDashboard(target.id));
          }}
        >
          Delete dashboard
        </button>
      </Dialog>

      <EditDashboardDialog
        dashboard={canWrite ? editing : null}
        onClose={() => setEditing(null)}
        onSaved={() => void load()}
      />
      <ShareDialog
        dashboardId={canWrite ? sharing : null}
        blockedReason={shared ? shareBlockedReason(parsePermissions(shared.permissions)) : null}
        onClose={() => setSharing(null)}
      />
      <AskDrawer open={asking} onClose={() => setAsking(false)} canWrite={canWrite} onPinned={() => void load()} />
    </div>
  );
}
