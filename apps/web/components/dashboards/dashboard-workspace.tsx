"use client";

import Link from "next/link";
import { useRouter } from "next/navigation";
import { useCallback, useEffect, useRef, useState } from "react";
import { flushSync } from "react-dom";

import { AddWidgetDialog } from "@/components/dashboards/add-widget-dialog";
import { AskDrawer } from "@/components/dashboards/ask-drawer";
import { DashboardGrid, type GridWidget } from "@/components/dashboards/dashboard-grid";
import { EditDashboardDialog } from "@/components/dashboards/edit-dashboard-dialog";
import { GlobalFilterBar } from "@/components/dashboards/global-filter-bar";
import { ShareDialog } from "@/components/dashboards/share-dialog";
import { SHARE_PANEL_ID, ShareExportPanel } from "@/components/dashboards/share-export-panel";
import {
  BOARD_BUTTON,
  BOARD_BUTTON_PRIMARY,
  BUTTON,
  BUTTON_DANGER,
  CARD,
  DASHBOARD_PAGE,
  Dialog,
  ErrorNote,
  Heading,
  PILL_ACCENT,
} from "@/components/dashboards/ui";
import { useWidgetStates } from "@/components/dashboards/use-widget-states";
import {
  duplicateDashboard,
  errorMessage,
  getDashboard,
  getDashboardData,
  listDashboards,
  parsePermissions,
  removeWidget,
  saveLayout,
  updateDashboard,
} from "@/lib/api/dashboards";
import { normalizeFilters } from "@/lib/dashboards/filters";
import {
  DUPLICATE_DENIED_NOTE,
  DUPLICATE_UNAVAILABLE_NOTE,
  shareBlockedReason,
  WRITE_UNAVAILABLE_NOTE,
} from "@/lib/dashboards/billing";
import { toLayoutPayload, type GridItem } from "@/lib/dashboards/grid-layout";
import type { Dashboard, DashboardDataResponse, GlobalFilters } from "@/lib/dashboards/types";

function withPositions(dashboard: Dashboard, items: ReadonlyArray<GridItem>): Dashboard {
  const byId = new Map(items.map((i) => [i.id, i]));
  return {
    ...dashboard,
    widgets: dashboard.widgets.map((w) => {
      const item = byId.get(w.id);
      return item ? { ...w, x: item.x, y: item.y, w: item.w, h: item.h } : w;
    }),
  };
}

export function DashboardWorkspace({ dashboardId }: { dashboardId: string }) {
  const [dashboard, setDashboard] = useState<Dashboard | null>(null);
  const [data, setData] = useState<DashboardDataResponse | null>(null);
  // Loaded data that no longer matches a preset saved before a failed reload.
  const [staleData, setStaleData] = useState<DashboardDataResponse | null>(null);
  const [renaming, setRenaming] = useState(false);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [override, setOverride] = useState<GlobalFilters | null>(null);
  const [presetError, setPresetError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const [editing, setEditing] = useState(false);
  const [adding, setAdding] = useState(false);
  const [asking, setAsking] = useState(false);
  const [sharing, setSharing] = useState(false);
  const [removing, setRemoving] = useState<string | null>(null);
  const [toast, setToast] = useState<string | null>(null);
  const [exporting, setExporting] = useState(false);
  const [duplicating, setDuplicating] = useState(false);
  const [atLimit, setAtLimit] = useState(false);
  const router = useRouter();

  // Layout saves run one at a time; a failure discards the ones queued after it.
  const confirmed = useRef<GridItem[]>([]);
  const queue = useRef<Promise<void>>(Promise.resolve());
  const generation = useRef(0);

  const load = useCallback(async () => {
    await queue.current;
    try {
      const [loaded, rendered] = await Promise.all([
        getDashboard(dashboardId),
        getDashboardData(dashboardId),
      ]);
      confirmed.current = loaded.widgets.map(({ id, x, y, w, h }) => ({ id, x, y, w, h }));
      setDashboard(loaded);
      setData(rendered);
      setLoadError(null);
      return true;
    } catch (e) {
      setLoadError(errorMessage(e));
      return false;
    }
  }, [dashboardId]);

  useEffect(() => {
    void Promise.resolve().then(load);
  }, [load]);

  const saved = dashboard?.global_filters ?? {};
  const filters = override ?? saved;
  const { states, filterError, retryFilter } = useWidgetStates(
    dashboard,
    data,
    filters,
    data !== null && staleData === data,
  );
  // Read-only until the server says otherwise, and again if a load fails.
  const canWrite =
    dashboard !== null && loadError === null && parsePermissions(dashboard.permissions).can_write;
  // The server decides whether a new share link can be created. Any writer can
  // still list and revoke existing links.
  const permissions = dashboard === null ? null : parsePermissions(dashboard.permissions);
  const shareReason = canWrite && permissions !== null ? shareBlockedReason(permissions) : null;
  const writeUnavailable =
    !canWrite && loadError === null && permissions?.permissions_unavailable === true;
  const compare = (filters.compare ?? "previous_period") === "previous_period";
  const editingLayout = editing && canWrite;
  const duplicateLocked = canWrite && permissions?.can_duplicate !== true;
  const duplicateNote = duplicateLocked
    ? permissions?.permissions_unavailable
      ? DUPLICATE_UNAVAILABLE_NOTE
      : DUPLICATE_DENIED_NOTE
    : atLimit
      ? "This organization has reached the limit of 100 dashboards. Delete a dashboard before duplicating another."
      : null;

  const duplicate = async () => {
    setDuplicating(true);
    setToast(null);
    try {
      // The copy should include any layout change still being saved.
      await queue.current;
      // The server enforces the limit; the count is read only when it matters.
      if ((await listDashboards()).dashboards.length >= 100) {
        setAtLimit(true);
        return;
      }
      const copy = await duplicateDashboard(dashboardId);
      router.push(`/app/dashboards/${copy.id}`);
    } catch (e) {
      setToast(errorMessage(e));
    } finally {
      setDuplicating(false);
    }
  };

  const toggleExport = () => {
    // Render before focusing the panel.
    flushSync(() => setExporting(!exporting));
    const panel = document.getElementById(SHARE_PANEL_ID);
    panel?.focus({ preventScroll: true });
    panel?.scrollIntoView?.({ block: "nearest" });
  };

  const changeLayout = (items: GridItem[]) => {
    setDashboard((current) => current && withPositions(current, items));
    const started = generation.current;
    queue.current = queue.current.then(async () => {
      if (started !== generation.current) return;
      try {
        await saveLayout(dashboardId, toLayoutPayload(items));
        confirmed.current = items;
      } catch (e) {
        generation.current += 1;
        const previous = confirmed.current;
        setDashboard((current) => current && withPositions(current, previous));
        setToast(`The layout was not saved and has been restored. ${errorMessage(e)}`);
      }
    });
  };

  const savePreset = async () => {
    setSaving(true);
    setPresetError(null);
    try {
      const requested = normalizeFilters(filters);
      const updated = await updateDashboard(dashboardId, { global_filters: requested });
      // The save is committed even if the reload fails, so show the saved preset.
      if (await load()) {
        setOverride(null);
      } else {
        // The save is committed even though the reload failed. Show the saved
        // preset and read its widget data separately from the stale response.
        const committed = updated?.global_filters ?? requested;
        setDashboard((current) => current && { ...current, global_filters: committed });
        setStaleData(data);
        setOverride(null);
      }
    } catch (e) {
      setPresetError(errorMessage(e));
    } finally {
      setSaving(false);
    }
  };

  const confirmRemove = async () => {
    const widgetId = removing;
    setRemoving(null);
    if (!widgetId) return;
    try {
      await queue.current;
      await removeWidget(dashboardId, widgetId);
      await load();
    } catch (e) {
      setToast(errorMessage(e));
    }
  };

  if (!dashboard) {
    return (
      <div data-testid="dashboard-workspace" className={`flex flex-col gap-[12px] ${DASHBOARD_PAGE}`}>
        <Heading kicker="Citation Intelligence" title="Dashboard" />
        {loadError ? (
          <ErrorNote>
            {loadError}{" "}
            <button type="button" className={BUTTON} onClick={() => void load()}>
              Retry
            </button>
          </ErrorNote>
        ) : (
          <p role="status">Loading dashboard…</p>
        )}
        <Link href="/app/dashboards" className="text-[color:var(--accent)] underline">
          Back to dashboards
        </Link>
      </div>
    );
  }

  const widgets: GridWidget[] = dashboard.widgets.map((w) => ({
    id: w.id,
    x: w.x,
    y: w.y,
    w: w.w,
    h: w.h,
    title: w.title || states[w.id]?.spec?.title || w.recipe_id,
    widgetType: w.widget_type,
    state: states[w.id] ?? { loading: true },
  }));

  return (
    <div data-testid="dashboard-workspace" className={`flex min-w-0 flex-col gap-[32px] ${DASHBOARD_PAGE}`}>
      <Link href="/app/dashboards" className="self-start text-[color:var(--accent)] underline">
        Back to dashboards
      </Link>
      <div className="flex flex-wrap items-end justify-between gap-[20px] border-b border-[color:var(--border)] pb-[24px]">
        <Heading
          kicker={
            editingLayout
              ? "Editing layout · changes save as you make them"
              : `Dashboard · ${dashboard.is_pinned ? "pinned" : "not pinned"}`
          }
          title={dashboard.name}
        >
          {editingLayout
            ? "Drag a panel to move it. Use the Move or resize button if you prefer not to drag."
            : dashboard.description}
        </Heading>
        <div className="flex min-w-0 flex-col items-start gap-[4px] sm:ml-auto sm:items-end">
          <div className="flex flex-wrap gap-[8px] sm:justify-end">
            {canWrite && (
              <>
                {!editingLayout && (
                  <>
                    <button
                      type="button"
                      className={BOARD_BUTTON}
                      disabled={duplicating || duplicateLocked || atLimit}
                      aria-describedby={duplicateNote ? "duplicate-note" : undefined}
                      onClick={() => void duplicate()}
                    >
                      Duplicate
                    </button>
                    <button
                      type="button"
                      className={BOARD_BUTTON}
                      aria-expanded={exporting}
                      aria-controls={exporting ? SHARE_PANEL_ID : undefined}
                      onClick={toggleExport}
                    >
                      Share or export
                    </button>
                  </>
                )}
                <button type="button" className={BOARD_BUTTON} onClick={() => setRenaming(true)}>
                  Edit details
                </button>
                <button type="button" className={BOARD_BUTTON_PRIMARY} aria-pressed={editing} onClick={() => setEditing(!editing)}>
                  {editing ? "Done editing" : "Edit layout"}
                </button>
                <button type="button" className={BOARD_BUTTON} onClick={() => setAdding(true)}>
                  Add widget
                </button>
                <button
                  type="button"
                  className={BOARD_BUTTON}
                  aria-describedby={shareReason ? "share-note" : undefined}
                  onClick={() => setSharing(true)}
                >
                  Share
                </button>
              </>
            )}
            <button type="button" className={BOARD_BUTTON} onClick={() => setAsking(true)}>
              Ask Citation Intelligence
            </button>
          </div>
          {duplicateNote && !editingLayout && (
            <p id="duplicate-note" role="status" className="m-0 max-w-[48ch] text-[length:var(--font-size-sm)] text-[color:var(--text-muted)] sm:text-right">
              {duplicateNote}
            </p>
          )}
          {shareReason && (
            <p id="share-note" role="status" className="m-0 max-w-[48ch] text-[length:var(--font-size-sm)] text-[color:var(--text-muted)] sm:text-right">
              {shareReason}
            </p>
          )}
        </div>
      </div>

      {exporting && canWrite && !editingLayout && (
        <ShareExportPanel
          dashboard={{ ...dashboard, widget_count: dashboard.widgets.length }}
          canShare={canWrite}
          onManageLinks={() => setSharing(true)}
          headingLevel="h2"
        />
      )}

      {editingLayout && (
        <div data-testid="edit-mode-banner" className="flex flex-wrap items-center gap-[8px] rounded-[var(--radius)] border border-[color:var(--border)] bg-[color:var(--bg-elev-2)] px-[16px] py-[12px] text-[13px]">
          <span className={PILL_ACCENT}>Edit mode</span>
          <span>Panels snap to a 12-column grid.</span>
        </div>
      )}

      {writeUnavailable && (
        <p role="status" className={`${CARD} m-0 px-[12px] py-[8px]`}>
          {WRITE_UNAVAILABLE_NOTE}
        </p>
      )}

      <GlobalFilterBar
        value={filters}
        saved={saved}
        canSave={canWrite}
        saving={saving}
        error={presetError ?? filterError}
        onRetryError={!presetError && filterError ? retryFilter : undefined}
        onChange={(next) => {
          setPresetError(null);
          setOverride(next);
        }}
        onSave={() => void savePreset()}
      />

      {loadError && (
        <ErrorNote>
          {loadError}{" "}
          <button type="button" className={BUTTON} onClick={() => void load()}>
            Retry
          </button>
        </ErrorNote>
      )}
      {toast && (
        <div role="alert" data-testid="toast" className={`${CARD} flex flex-wrap items-center justify-between gap-[8px] !border-[color:var(--danger)] px-[12px] py-[8px]`}>
          <span>{toast}</span>
          <button type="button" className={BUTTON} onClick={() => setToast(null)}>
            Dismiss
          </button>
        </div>
      )}

      {/* On the board the add tile is the last cell of the panel grid, so it
          sits one 20 px grid gap under the panels, not a 32 px section gap. */}
      <div data-testid="dashboard-panels" className="flex min-w-0 flex-col gap-[20px]">
        {widgets.length === 0 ? (
          <p className={`${CARD} m-0 p-[16px]`}>
            This dashboard has no widgets yet.
            {canWrite ? " Add one, or pin an answer from Ask Citation Intelligence." : ""}
          </p>
        ) : (
          <DashboardGrid
            widgets={widgets}
            compare={compare}
            compareRequested={compare}
            editing={editingLayout}
            onLayout={changeLayout}
            onRemove={setRemoving}
          />
        )}
        {editingLayout && (
          <button
            type="button"
            data-testid="add-panel-tile"
            className="flex min-h-[96px] w-full cursor-pointer items-center justify-center rounded-[var(--radius)] border border-dashed border-[color:var(--border-strong)] bg-transparent text-[14px] font-semibold text-[color:var(--accent)] hover:bg-[color:var(--bg-elev-2)]"
            onClick={() => setAdding(true)}
          >
            + Add a panel here
          </button>
        )}
      </div>

      <AddWidgetDialog open={adding && canWrite} dashboardId={dashboardId} compare={compare} onClose={() => setAdding(false)} onAdded={() => void load()} />
      <EditDashboardDialog
        dashboard={renaming && canWrite ? dashboard : null}
        onClose={() => setRenaming(false)}
        onSaved={() => void load()}
      />
      <ShareDialog
        dashboardId={sharing && canWrite ? dashboardId : null}
        blockedReason={shareReason}
        onClose={() => setSharing(false)}
      />
      <AskDrawer
        open={asking}
        onClose={() => setAsking(false)}
        canWrite={canWrite}
        onPinned={(target) => {
          if (target === dashboardId) void load();
        }}
      />
      <Dialog open={removing !== null && canWrite} onClose={() => setRemoving(null)} title="Remove widget?">
        <p className="mt-0">The widget will be removed from this dashboard.</p>
        <button type="button" className={BUTTON_DANGER} onClick={() => void confirmRemove()}>
          Remove widget
        </button>
      </Dialog>
    </div>
  );
}
