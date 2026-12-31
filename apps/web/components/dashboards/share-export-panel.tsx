"use client";

import { useRef, useState } from "react";

import { PrintReport } from "@/components/dashboards/print-report";
import { BOARD_BUTTON, CARD, DASHBOARD_KICKER, ErrorNote } from "@/components/dashboards/ui";
import { errorMessage, getDashboard, getDashboardData } from "@/lib/api/dashboards";
import { dashboardCsv, dashboardDefinition } from "@/lib/dashboards/export";
import type { Dashboard, DashboardDataResponse, DashboardSummary } from "@/lib/dashboards/types";

export const SHARE_PANEL_ID = "share-and-export";

function download(filename: string, type: string, content: string) {
  const url = URL.createObjectURL(new Blob([content], { type }));
  const anchor = document.createElement("a");
  anchor.href = url;
  anchor.download = filename;
  document.body.append(anchor);
  anchor.click();
  anchor.remove();
  setTimeout(() => URL.revokeObjectURL(url), 0);
}

const slug = (name: string) =>
  name.toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-+|-+$/g, "").slice(0, 60) || "dashboard";

export function ShareExportPanel({
  dashboard,
  canShare,
  onManageLinks,
  headingLevel: Title = "h3",
}: {
  dashboard: DashboardSummary;
  /** Writers may open the share dialog; its own billing locks still apply. */
  canShare: boolean;
  onManageLinks: () => void;
  /** "h2" where the panel sits directly under the page heading. */
  headingLevel?: "h2" | "h3";
}) {
  const [notice, setNotice] = useState("");
  const reportButton = useRef<HTMLButtonElement>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [report, setReport] = useState<{ dashboard: Dashboard; data: DashboardDataResponse } | null>(null);
  const path = `/app/dashboards/${dashboard.id}`;
  const url = typeof window === "undefined" ? path : `${window.location.origin}${path}`;

  const copy = async () => {
    try {
      await navigator.clipboard.writeText(url);
      setNotice("Link copied.");
    } catch {
      setNotice("Copying is not available. Select the link and copy it.");
    }
  };

  const exportFile = async (kind: "csv" | "definition") => {
    setBusy(true);
    setError(null);
    setNotice("");
    try {
      const loaded = await getDashboard(dashboard.id);
      const file = `${slug(loaded.name)}.${kind === "csv" ? "csv" : "json"}`;
      if (kind === "csv") {
        download(file, "text/csv;charset=utf-8", dashboardCsv(loaded, await getDashboardData(dashboard.id)));
      } else {
        download(file, "application/json", dashboardDefinition(loaded));
      }
      setNotice(`Downloaded ${file}.`);
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setBusy(false);
    }
  };

  const openReport = async () => {
    setBusy(true);
    setError(null);
    setNotice("");
    try {
      const [loaded, data] = await Promise.all([getDashboard(dashboard.id), getDashboardData(dashboard.id)]);
      setReport({ dashboard: loaded, data });
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setBusy(false);
    }
  };

  return (
    <section
      id={SHARE_PANEL_ID}
      tabIndex={-1}
      aria-label="Share and export"
      data-testid="share-export-panel"
      className={`${CARD} flex min-w-0 flex-col gap-[14px] p-[20px]`}
    >
      <p className={DASHBOARD_KICKER}>Share and export</p>
      <Title className="m-0 break-words font-[family-name:var(--font-body)] text-[15px] font-semibold leading-[1.35]">
        {dashboard.name}
      </Title>
      <div className="flex flex-wrap gap-[24px]">
        <div className="flex min-w-0 flex-[1_1_320px] flex-col gap-[12px]">
          <span className="text-[12px] font-semibold">Who can open it</span>
          <p className="m-0 text-[color:var(--text-muted)]">
            Signed-in members of your organization. Anyone holding a read-only share link can also view it.
          </p>
          <span data-testid="dashboard-link" className="break-all font-[family-name:var(--font-mono)] text-[12px] leading-[1.55] text-[color:var(--text-faint)]">
            {url}
          </span>
          <div className="flex flex-wrap gap-[8px]">
            <button type="button" className={BOARD_BUTTON} onClick={() => void copy()}>
              Copy link
            </button>
            {canShare && (
              <button type="button" className={BOARD_BUTTON} onClick={onManageLinks}>
                Manage read-only links
              </button>
            )}
          </div>
        </div>
        <div className="flex min-w-0 flex-[1_1_320px] flex-col gap-[12px]">
          <span className="text-[12px] font-semibold">Export the current view</span>
          <div className="flex flex-wrap gap-[8px]">
            <button type="button" className={BOARD_BUTTON} disabled={busy} ref={reportButton} onClick={() => void openReport()}>
              PDF report
            </button>
            <button type="button" className={BOARD_BUTTON} disabled={busy} onClick={() => void exportFile("csv")}>
              CSV data
            </button>
            <button type="button" className={BOARD_BUTTON} disabled={busy} onClick={() => void exportFile("definition")}>
              Dashboard definition
            </button>
          </div>
          <span data-testid="export-note" className="text-[12px] leading-[1.55] text-[color:var(--text-faint)]">
            Exports use the date range, domain and provider filter saved on this dashboard.
          </span>
        </div>
      </div>
      {error && <ErrorNote>{error}</ErrorNote>}
      {/* Always mounted so a notice is announced, but out of the layout while
          empty: an empty flex child would still add the panel's 14 px gap. */}
      <p role="status" data-testid="share-export-status" className={notice ? "m-0" : "sr-only"}>
        {notice}
      </p>
      {report && <PrintReport {...report} returnFocus={reportButton} onClose={() => setReport(null)} />}
    </section>
  );
}
