"use client";

import Link from "next/link";
import { useRouter } from "next/navigation";
import { useCallback, useEffect, useState } from "react";
import { flushSync } from "react-dom";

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
import { SHARE_PANEL_ID, ShareExportPanel } from "@/components/dashboards/share-export-panel";
import { TemplateThumbnail } from "@/components/dashboards/template-thumbnail";
import {
  BOARD_BUTTON,
  BOARD_BUTTON_PRIMARY,
  BOARD_BUTTON_SMALL,
  BOARD_BUTTON_SMALL_DANGER,
  BOARD_FIELD,
  BOARD_INPUT,
  BUTTON,
  BUTTON_DANGER,
  BUTTON_PRIMARY,
  CARD,
  DASHBOARD_H2,
  DASHBOARD_KICKER,
  DASHBOARD_PAGE,
  Dialog,
  ErrorNote,
  Heading,
  INPUT,
  PILL,
  PILL_ACCENT,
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

const MONTHS = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"] as const;

/** "27 Dec", as on the design board. Dates are read in UTC so the day does not shift by time zone. */
export function formatEdited(iso: string): string {
  const date = new Date(iso);
  if (Number.isNaN(date.getTime())) return iso.slice(0, 10);
  return `${date.getUTCDate()} ${MONTHS[date.getUTCMonth()]}`;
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
  // Null shows the default: the first pinned dashboard, else the first one.
  const [selected, setSelected] = useState<string | null>(null);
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
  const panelTarget = dashboards?.find((d) => d.id === selected) ?? sortDashboards(dashboards ?? [])[0];
  const showPanel = (dashboardId: string) => {
    // Another dashboard remounts the panel, so render before focusing it.
    flushSync(() => setSelected(dashboardId));
    const panel = document.getElementById(SHARE_PANEL_ID);
    panel?.focus({ preventScroll: true });
    panel?.scrollIntoView?.({ block: "nearest" });
  };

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
    <div className={`flex min-w-0 flex-col gap-[32px] ${DASHBOARD_PAGE}`} data-testid="dashboards-page">
      <div className="flex flex-wrap items-end justify-between gap-[20px] border-b border-[color:var(--border)] pb-[24px]">
        <Heading kicker="Dashboard library" title="Build the view you need">
          Start from an empty canvas or a template. Pinned dashboards are listed first.
        </Heading>
        <div className="flex flex-wrap gap-[8px]">
          <button type="button" className={BOARD_BUTTON} onClick={() => setAsking(true)}>
            Ask Citation Intelligence
          </button>
          {canWrite && (
            <button
              type="button"
              className={BOARD_BUTTON_PRIMARY}
              onClick={() => {
                setName("");
                setDescription("");
                setCreating(true);
              }}
            >
              {/* One flex item, so the button's 8 px gap does not replace the word space. */}
              <span data-testid="new-dashboard-label">
                <span aria-hidden="true">+ </span>New dashboard
              </span>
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

      {/* As on the board: 12 px between kicker and headline, 20 px before the content. */}
      <section aria-label="Your dashboards" className="flex flex-col gap-[20px]">
        <div data-testid="section-heading" className="flex flex-col gap-[12px]">
          <p className={DASHBOARD_KICKER}>Your dashboards</p>
          <h2 className={DASHBOARD_H2}>Made by your team</h2>
        </div>
        <label className={`${BOARD_FIELD} max-w-[360px]`}>
          Search dashboards
          <input type="search" className={BOARD_INPUT} value={search} onChange={(e) => setSearch(e.target.value)} />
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
        <ul className="m-0 grid list-none grid-cols-1 gap-[20px] p-0 lg:grid-cols-2 xl:grid-cols-3">
          {shown.map((d) => (
            <li key={d.id} data-testid="dashboard-card" className={`${CARD} flex min-w-0 flex-col gap-[14px] p-[20px]`}>
              <div className="flex items-center justify-between gap-[8px]">
                <h3 id={`dashboard-name-${d.id}`} className="m-0 min-w-0 break-words font-[family-name:var(--font-body)] text-[15px] font-semibold leading-[1.35]">
                  <Link href={`/app/dashboards/${d.id}`} className="text-[color:var(--text)] underline-offset-4 hover:underline">
                    {d.name}
                  </Link>
                </h3>
                <span className={d.is_pinned ? PILL_ACCENT : PILL}>
                  {d.is_pinned ? "Pinned" : "Not pinned"}
                </span>
              </div>
              <p data-testid="dashboard-meta" className="m-0 text-[12px] leading-[1.55] text-[color:var(--text-faint)]">
                {d.is_pinned ? "Pinned · " : ""}
                {d.widget_count} {d.widget_count === 1 ? "panel" : "panels"} · edited {formatEdited(d.updated_at)}
              </p>
              {d.description && (
                <p className="m-0 text-[13px] leading-[1.55] text-[color:var(--text-muted)]">{d.description}</p>
              )}
              {canWrite && (shareLocked(d) || duplicateLocked(d)) && (
                <p id={`billing-note-${d.id}`} role="status" className="m-0 text-[color:var(--text-muted)]">
                  {lockedNote(d)}
                </p>
              )}
              <div className="mt-auto flex flex-wrap gap-[8px]">
                <Link href={`/app/dashboards/${d.id}`} className={BOARD_BUTTON_SMALL} aria-label={`Open ${d.name}`}>
                  Open
                </Link>
                {canWrite && (
                  <>
                  <button type="button" className={BOARD_BUTTON_SMALL} aria-label={`Edit ${d.name}`} onClick={() => setEditing(d)}>
                    Edit
                  </button>
                  <button type="button" className={BOARD_BUTTON_SMALL} disabled={busy} aria-label={`${d.is_pinned ? "Unpin" : "Pin"} ${d.name}`} onClick={() => void act(() => setDashboardPinned(d.id, !d.is_pinned))}>
                    {d.is_pinned ? "Unpin" : "Pin"}
                  </button>
                  <button
                    type="button"
                    className={BOARD_BUTTON_SMALL}
                    disabled={busy || duplicateLocked(d) || atLimit}
                    aria-label={`Duplicate ${d.name}`}
                    aria-describedby={duplicateLocked(d) ? `billing-note-${d.id}` : atLimit ? "dashboard-limit-note" : undefined}
                    onClick={() => void act(() => duplicateDashboard(d.id))}
                  >
                    Duplicate
                  </button>
                  <button
                    type="button"
                    className={BOARD_BUTTON_SMALL}
                    aria-label={`Share ${d.name}`}
                    aria-describedby={shareLocked(d) ? `billing-note-${d.id}` : undefined}
                    onClick={() => setSharing(d.id)}
                  >
                    Share
                  </button>
                  <button type="button" className={BOARD_BUTTON_SMALL_DANGER} aria-label={`Delete ${d.name}`} onClick={() => setDeleting(d)}>
                    Delete
                  </button>
                  </>
                )}
                <button
                  type="button"
                  className={BOARD_BUTTON_SMALL}
                  // Readers keep the visible "Export" as the name: a dashboard
                  // name may contain words that read as write actions.
                  aria-label={canWrite ? `Share or export ${d.name}` : undefined}
                  aria-describedby={canWrite ? undefined : `dashboard-name-${d.id}`}
                  aria-controls={SHARE_PANEL_ID}
                  onClick={() => showPanel(d.id)}
                >
                  {canWrite ? "Share or export" : "Export"}
                </button>
              </div>
            </li>
          ))}
        </ul>
      </section>

      {panelTarget && (
        <ShareExportPanel
          key={panelTarget.id}
          dashboard={panelTarget}
          canShare={canWrite}
          onManageLinks={() => setSharing(panelTarget.id)}
        />
      )}

      {canWrite && templates.length > 0 && (
        <section aria-label="Start from template" className="flex flex-col gap-[20px] border-t border-[color:var(--border)] pt-[32px]">
          <div data-testid="section-heading" className="flex flex-col gap-[12px]">
            <p className={DASHBOARD_KICKER}>Starter templates</p>
            <h2 className={DASHBOARD_H2}>Begin with a proven layout</h2>
          </div>
          <ul className="m-0 grid list-none grid-cols-1 gap-[20px] p-0 md:grid-cols-2 xl:grid-cols-4">
            {templates.map((t) => (
              <li key={t.template_id} data-testid={`template-${t.template_id}`} className={`${CARD} flex flex-col gap-[14px] p-[20px]`}>
                <TemplateThumbnail templateId={t.template_id} />
                <h3 className="m-0 font-[family-name:var(--font-body)] text-[15px] font-semibold leading-[1.35]">{t.name}</h3>
                {/* The board's template text: `.sub` at 13 px. The copy is the API's. */}
                <p data-testid="template-description" className="m-0 max-w-[68ch] flex-1 text-[13px] leading-[1.55] text-[color:var(--text-muted)]">
                  {t.description}
                </p>
                <button type="button" className={`${BOARD_BUTTON} mt-auto w-full`} disabled={busy} aria-label={`Use template ${t.name}`} onClick={() => void open({ template_id: t.template_id })}>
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
