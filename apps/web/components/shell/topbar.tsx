"use client";

import Link from "next/link";
import { usePathname, useRouter } from "next/navigation";
import { useEffect, useState, useTransition } from "react";

import { AccountMenu } from "@/components/auth/account-menu";
import { useHosted } from "@/components/auth/hosted-context";
import { ThemeToggle } from "@/app/theme-toggle";
import { KBD } from "@/components/ui/kbd";
import { useDeployment } from "@/components/shell/deployment-switch";
import { ProjectSwitcher } from "@/components/shell/project-switcher";
import { NAV_GROUPS, visibleNavGroups } from "@/components/shell/sidebar";
import { Icon, ICON_DEFAULTS, type LucideIcon } from "@/lib/icons";

/** Derive route → label map from the canonical NAV_GROUPS source of truth. */
function buildRouteTitles(): Readonly<Record<string, string>> {
  const map: Record<string, string> = {
    // Root / is keyed by empty string
    "": "Overview",
    // Design sandbox has a URL-encoded segment
    "%5Fdesign-sandbox": "Design sandbox",
    _design_sandbox: "Design sandbox",
  };
  for (const group of NAV_GROUPS) {
    for (const item of group.items) {
      if (item.href === "/") continue; // already handled above
      const seg = item.href.slice(1); // strip leading "/"
      map[seg] = item.label;
    }
  }
  return map;
}

const ROUTE_TITLES: Readonly<Record<string, string>> = buildRouteTitles();

function titleForPath(pathname: string): string {
  if (pathname === "/" || pathname === "") return ROUTE_TITLES[""];
  if (pathname.startsWith("/app/dashboards")) return "Dashboards";
  const seg = pathname.split("/").filter(Boolean)[0] ?? "";
  return ROUTE_TITLES[seg] ?? seg.charAt(0).toUpperCase() + seg.slice(1);
}

interface TopbarProps {
  /** Opens the Command Palette — wired by AppShell. */
  onOpenPalette: () => void;
}

export function Topbar({ onOpenPalette }: TopbarProps) {
  const pathname = usePathname() ?? "/";
  const router = useRouter();
  const title = titleForPath(pathname);
  const [isSyncing, startSync] = useTransition();
  const [alertCount, setAlertCount] = useState<number | undefined>(undefined);
  const [project, setProject] = useState<string>("anseo");

  // Live unread count for the bell: open anomalies in the last 7d. Best-effort
  // — a fetch failure simply leaves the badge off.
  useEffect(() => {
    let active = true;
    fetch("/api/analytics/anomalies?window=7d", { cache: "no-store" })
      .then((response) => {
        if (!response.ok) throw new Error("Anomalies could not be loaded.");
        return response.json() as Promise<{ count: number }>;
      })
      .then(({ count }) => {
        if (active) setAlertCount(count);
      })
      .catch(() => {});
    return () => {
      active = false;
    };
  }, [pathname]);

  // Reflect the operator-selected project in the breadcrumb (Story 36.8).
  // Best-effort: a fetch failure leaves the default label.
  useEffect(() => {
    let active = true;
    fetch("/api/projects/select", { cache: "no-store" })
      .then((r) => (r.ok ? r.json() : Promise.reject(r.status)))
      .then((j: { name?: string | null }) => {
        if (active && j.name) setProject(j.name);
      })
      .catch(() => {});
    return () => {
      active = false;
    };
  }, [pathname]);

  return (
    <header
      data-testid="app-topbar"
      className="sticky top-0 z-10 border-b border-[color:var(--border)] backdrop-blur-[8px]"
      style={{
        background: "color-mix(in oklch, var(--bg-elev) 92%, transparent)",
      }}
    >
      <div className="flex items-center justify-between gap-[12px] px-[18px] py-[8px] max-md:gap-[6px] max-md:px-[10px]">
        <div className="flex min-w-0 items-center gap-[8px]">
          <MobileNav key={pathname} onOpenPalette={onOpenPalette} />
          <Breadcrumbs project={project} title={title} />
        </div>
        <div className="flex items-center gap-[8px] max-md:gap-[4px]">
          <div className="max-md:hidden">
            <SearchTrigger onClick={onOpenPalette} />
          </div>
          <IconBtn
            icon={Icon.Refresh}
            tooltip="Re-sync"
            onClick={() => startSync(() => router.refresh())}
            busy={isSyncing}
          />
          <IconBtn
            icon={Icon.Bell}
            tooltip="Notifications"
            onClick={() => router.push("/alerts")}
            badge={alertCount && alertCount > 0 ? alertCount : undefined}
          />
          <ThemeToggle />
        </div>
      </div>
    </header>
  );
}

function Breadcrumbs({ project, title }: { project: string; title: string }) {
  return (
    <div className="flex min-w-0 items-center gap-[8px]">
      <span className="max-md:hidden font-[family-name:var(--font-mono)] text-[length:var(--font-size-xs)] text-[color:var(--text-faint)]">
        {project}
      </span>
      <Icon.ChevronRight
        size={11}
        strokeWidth={ICON_DEFAULTS.strokeWidth}
        className="max-md:hidden text-[color:var(--text-faint)]"
      />
      <span className="truncate font-[family-name:var(--font-display)] text-[16px] font-medium tracking-[var(--display-tracking)] text-[color:var(--text)]">
        {title}
      </span>
    </div>
  );
}

/** Stands in for the sidebar below 768px. */
function MobileNav({ onOpenPalette }: { onOpenPalette: () => void }) {
  // Links mount only while open, so they never duplicate the sidebar's text.
  const [open, setOpen] = useState(false);
  const hosted = useHosted();
  return (
    <details
      className="relative md:hidden"
      data-testid="mobile-nav"
      onToggle={(event) => setOpen(event.currentTarget.open)}
    >
      <summary className="cursor-pointer list-none border border-[color:var(--border)] px-[8px] py-[3px] text-[length:var(--font-size-sm)]">
        Menu
      </summary>
      {open && (
        // The panel must not clip: the project dropdown extends past the switcher.
        <div className="absolute left-0 top-full z-20 mt-[4px] flex w-[220px] flex-col border border-[color:var(--border)] bg-[color:var(--bg-elev)] p-[6px]">
          <MobileProjectSwitcher />
          <button
            type="button"
            className="mt-[6px] flex cursor-pointer items-center gap-[6px] border border-[color:var(--border)] bg-[color:var(--bg-sunken)] px-[8px] py-[6px] text-left text-[length:var(--font-size-sm)] text-[color:var(--text-muted)]"
            onClick={(event) => {
              const menu = event.currentTarget.closest("details");
              setOpen(false);
              if (menu) {
                menu.open = false;
                // The palette returns focus to whatever held it when it opened.
                menu.querySelector("summary")?.focus();
              }
              onOpenPalette();
            }}
          >
            <Icon.Search size={12} strokeWidth={ICON_DEFAULTS.strokeWidth} aria-hidden />
            Search or run a command
          </button>
          <nav aria-label="Mobile" className="mt-[6px] flex max-h-[60vh] flex-col overflow-y-auto">
            {visibleNavGroups(hosted).flatMap((g) => g.items).map((item) => (
              <Link key={item.href} href={item.href} className="px-[8px] py-[6px] text-[color:var(--text)]">
                {item.label}
              </Link>
            ))}
          </nav>
          {hosted && <AccountMenu />}
        </div>
      )}
    </details>
  );
}

/** Mounted with the menu, so the serve tier is only read once it is opened. */
function MobileProjectSwitcher() {
  const deployment = useDeployment();
  return <ProjectSwitcher deployment={deployment} />;
}

function SearchTrigger({ onClick }: { onClick: () => void }) {
  return (
    <button
      type="button"
      onClick={onClick}
      data-testid="search-trigger"
      className="inline-flex min-w-[200px] cursor-pointer items-center gap-[8px] border border-[color:var(--border)] bg-[color:var(--bg-sunken)] px-[8px] py-[4px] font-[family-name:var(--font-body)] text-[length:var(--font-size-sm)] text-[color:var(--text-muted)]"
    >
      <Icon.Search
        size={12}
        strokeWidth={ICON_DEFAULTS.strokeWidth}
        className="text-[color:var(--text-faint)]"
      />
      <span className="flex-1 text-left">Search or run a command…</span>
      <KBD>⌘K</KBD>
    </button>
  );
}

function IconBtn({
  icon: IconCmp,
  tooltip,
  badge,
  onClick,
  busy,
}: {
  icon: LucideIcon;
  tooltip: string;
  badge?: number;
  onClick?: () => void;
  busy?: boolean;
}) {
  return (
    <button
      type="button"
      title={tooltip}
      aria-label={tooltip}
      onClick={onClick}
      disabled={busy}
      className="relative inline-flex cursor-pointer items-center justify-center border border-[color:var(--border)] bg-transparent p-[5px] text-[color:var(--text-muted)] hover:text-[color:var(--text)] disabled:cursor-default disabled:opacity-60"
    >
      <IconCmp
        size={13}
        strokeWidth={ICON_DEFAULTS.strokeWidth}
        className={busy ? "animate-spin" : undefined}
      />
      {badge != null && (
        <span
          aria-label={`${badge} unread`}
          className="absolute -right-[4px] -top-[4px] inline-flex h-[14px] min-w-[14px] items-center justify-center bg-[color:var(--danger)] px-[3px] font-[family-name:var(--font-mono)] text-[9px] text-[color:var(--bg)]"
        >
          {badge}
        </span>
      )}
    </button>
  );
}
