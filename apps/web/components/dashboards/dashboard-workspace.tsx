"use client";

import Link from "next/link";
import { useCallback, useEffect, useRef, useState } from "react";

import { AddWidgetDialog } from "@/components/dashboards/add-widget-dialog";
import { AskDrawer } from "@/components/dashboards/ask-drawer";
import { DashboardGrid, type GridWidget } from "@/components/dashboards/dashboard-grid";
import { EditDashboardDialog } from "@/components/dashboards/edit-dashboard-dialog";
import { GlobalFilterBar } from "@/components/dashboards/global-filter-bar";
import { ShareDialog } from "@/components/dashboards/share-dialog";
import {
  BUTTON,
  BUTTON_DANGER,
  BUTTON_PRIMARY,
  CARD,
  Dialog,
  ErrorNote,
  Heading,
} from "@/components/dashboards/ui";
import { useWidgetStates } from "@/components/dashboards/use-widget-states";
import {
  errorMessage,
  getDashboard,
  getDashboardData,
  parsePermissions,
  removeWidget,
  saveLayout,
  updateDashboard,
} from "@/lib/api/dashboards";
import { normalizeFilters } from "@/lib/dashboards/filters";
import { BILLING_SHARE_NOTE, BRAND_SHARE_NOTE } from "@/lib/dashboards/billing";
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
  // The server decides whether this dashboard can be shared, from the widget
  // capabilities and the caller's grants. Anything but true stays disabled.
  const permissions = dashboard === null ? null : parsePermissions(dashboard.permissions);
  const billingLocked =
    canWrite && permissions !== null && permissions.can_share !== true;
  const shareBlockedByBrand =
    billingLocked && permissions !== null && permissions.can_duplicate === true;
  const compare = (filters.compare ?? "previous_period") === "previous_period";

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
      <div data-testid="dashboard-workspace" className="flex flex-col gap-[12px]">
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
    <div data-testid="dashboard-workspace" className="flex min-w-0 flex-col gap-[16px]">
      <Link href="/app/dashboards" className="self-start text-[color:var(--accent)] underline">
        Back to dashboards
      </Link>
      <div className="flex flex-wrap items-end justify-between gap-[12px]">
        <Heading kicker="Citation Intelligence" title={dashboard.name}>
          {dashboard.description}
        </Heading>
        <div className="flex flex-wrap gap-[8px]">
          {canWrite && (
            <>
              <button type="button" className={BUTTON} onClick={() => setRenaming(true)}>
                Edit details
              </button>
              <button type="button" className={editing ? BUTTON_PRIMARY : BUTTON} aria-pressed={editing} onClick={() => setEditing(!editing)}>
                {editing ? "Done editing" : "Edit layout"}
              </button>
              <button type="button" className={BUTTON} onClick={() => setAdding(true)}>
                Add widget
              </button>
              <button
                type="button"
                className={BUTTON}
                disabled={billingLocked}
                aria-describedby={billingLocked ? "billing-share-note" : undefined}
                onClick={() => setSharing(true)}
              >
                Share
              </button>
            </>
          )}
          <button type="button" className={BUTTON} onClick={() => setAsking(true)}>
            Ask Citation Intelligence
          </button>
        </div>
      </div>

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

      {widgets.length === 0 ? (
        <p className={`${CARD} m-0 p-[16px]`}>
          This dashboard has no widgets yet.
          {canWrite ? " Add one, or pin an answer from Ask Citation Intelligence." : ""}
        </p>
      ) : (
        <DashboardGrid
          widgets={widgets}
          compare={compare}
          compareRequested={filters.compare !== "none"}
          compareMode={filters.compare ?? "previous_period"}
          editing={editing && canWrite}
          onLayout={changeLayout}
          onRemove={setRemoving}
        />
      )}

      <AddWidgetDialog open={adding && canWrite} dashboardId={dashboardId} onClose={() => setAdding(false)} onAdded={() => void load()} />
      <EditDashboardDialog
        dashboard={renaming && canWrite ? dashboard : null}
        onClose={() => setRenaming(false)}
        onSaved={() => void load()}
      />
      {billingLocked && (
        <p id="billing-share-note" role="status" className="m-0 text-[color:var(--text-muted)]">
          {shareBlockedByBrand ? BRAND_SHARE_NOTE : BILLING_SHARE_NOTE}
        </p>
      )}
      <ShareDialog
        dashboardId={sharing && canWrite && !billingLocked ? dashboardId : null}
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
