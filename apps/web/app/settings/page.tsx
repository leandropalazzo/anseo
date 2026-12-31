"use client";

import { useRouter } from "next/navigation";
import { useEffect, useState } from "react";
import { Bot, Box, Cloud, Cpu, Database, FolderTree, KeyRound, Lock, Search, Sparkles, Tag } from "lucide-react";
import type { LucideIcon } from "lucide-react";

import { useHosted } from "@/components/auth/hosted-context";
import { Button } from "@/components/ui/button";
import { Card } from "@/components/ui/card";
import { ICON_DEFAULTS } from "@/lib/icons";
import { clearOnboardedFlag } from "@/lib/legacy-compat";
import { accessFor, NO_ACCESS, type SettingsAccess } from "@/lib/settings/access";

import { BillingSection } from "./_components/billing";
import { BrandSection } from "./_components/brand";
import { ProjectsSection } from "./_components/projects";
import { DeploySection } from "./_components/deploy";
import { ExtractorsSection } from "./_components/extractors";
import { HostedAnalyticsKeysSection } from "./_components/hosted-analytics-keys";
import { HostedBillingSection } from "./_components/hosted-billing";
import { HostedProviderKeysSection } from "./_components/hosted-provider-keys";
import { PrivacySection } from "./_components/privacy";
import { ProvidersSection } from "./_components/providers";
import { TeamSection } from "./_components/team";

type SectionId =
  | "projects"
  | "providers"
  | "brand"
  | "privacy"
  | "deploy"
  | "extract"
  | "team"
  | "billing"
  // Hosted only (Story 66.7).
  | "provider-keys"
  | "analytics-keys";

interface SectionMeta {
  id: SectionId;
  label: string;
  icon: LucideIcon;
}

const SECTIONS: ReadonlyArray<SectionMeta> = [
  { id: "projects",  label: "Projects",            icon: FolderTree },
  { id: "providers", label: "Providers & keys", icon: Database },
  { id: "brand",     label: "Brand & competitors", icon: Tag },
  { id: "privacy",   label: "Privacy posture",  icon: Lock },
  { id: "deploy",    label: "Deployment",       icon: Cloud },
  { id: "extract",   label: "Extractors",       icon: Search },
  { id: "team",      label: "Team & roles",     icon: Bot },
  { id: "billing",   label: "Billing",          icon: Box },
];

/** Sections that exist in both modes; the rest describe a local deployment. */
const HOSTED_SECTIONS: ReadonlySet<SectionId> = new Set(["projects", "providers", "brand"]);

/**
 * Hosted screens for billing and keys (Story 66.7), each offered only to roles
 * that can read it. Self-host never shows them.
 */
const HOSTED_ONLY: ReadonlyArray<SectionMeta & { offered: (access: SettingsAccess) => boolean }> = [
  { id: "provider-keys", label: "Project provider keys", icon: KeyRound, offered: (a) => a.keyList },
  { id: "analytics-keys", label: "Analytics model keys", icon: Cpu, offered: (a) => a.keyList },
  { id: "billing", label: "Billing", icon: Box, offered: (a) => a.billingRead },
];

export default function SettingsPage() {
  const hosted = useHosted();
  const router = useRouter();
  const [section, setSection] = useState<SectionId>("projects");
  // Nothing more is offered until the signed-in user's role is known.
  const [access, setAccess] = useState<SettingsAccess>(NO_ACCESS);
  const [returned, setReturned] = useState<"success" | "cancelled" | null>(null);

  useEffect(() => {
    if (!hosted) return;
    let cancelled = false;
    // Stripe returns to `?section=billing&checkout=...`.
    const query = new URLSearchParams(window.location.search);
    const asked = query.get("section");
    const outcome = query.get("checkout");
    fetch("/api/settings/access", { cache: "no-store" })
      .then((r) => (r.ok ? r.json() : null))
      .then((body: { role?: unknown } | null) => {
        if (cancelled) return;
        const granted = accessFor(body?.role);
        setAccess(granted);
        const target = HOSTED_ONLY.find((s) => s.id === asked && s.offered(granted));
        if (target) {
          setSection(target.id);
          if (target.id === "billing" && (outcome === "success" || outcome === "cancelled")) setReturned(outcome);
        } else if (granted.billingRead && !granted.keyList) {
          // A Billing member can read nothing else here: open on billing.
          setSection("billing");
        }
      })
      .catch(() => {
        /* the role stays unknown and nothing more is offered */
      });
    return () => {
      cancelled = true;
    };
  }, [hosted]);

  const sections: ReadonlyArray<SectionMeta> = hosted
    ? [...SECTIONS.filter((s) => HOSTED_SECTIONS.has(s.id)), ...HOSTED_ONLY.filter((s) => s.offered(access))]
    : SECTIONS;

  const rerunOnboarding = () => {
    try {
      clearOnboardedFlag(window.localStorage);
    } catch {
      /* localStorage unavailable (Safari private, quota) — proceed anyway */
    }
    router.push("/onboarding");
  };

  return (
    <section
      data-testid="settings-page"
      className={
        hosted
          ? "grid grid-cols-1 gap-[12px] md:[grid-template-columns:200px_minmax(0,1fr)]"
          : "grid gap-[12px] [grid-template-columns:200px_1fr]"
      }
    >
      <div className="flex flex-col gap-[12px]">
        <Card padding={false} title="Settings">
          <div className="flex flex-col">
            {sections.map((s) => {
              const active = section === s.id;
              const Icon = s.icon;
              return (
                <button
                  key={s.id}
                  type="button"
                  onClick={() => setSection(s.id)}
                  className={[
                    "flex cursor-pointer appearance-none items-center gap-[8px] border-0 border-b border-[color:var(--hairline)] px-[12px] py-[8px] text-left text-[length:var(--font-size-sm)]",
                    active
                      ? "bg-[color:var(--bg-elev-2)] text-[color:var(--text)]"
                      : "bg-transparent text-[color:var(--text-muted)] hover:text-[color:var(--text)]",
                  ].join(" ")}
                  style={{
                    borderLeft: active
                      ? "2px solid var(--accent)"
                      : "2px solid transparent",
                  }}
                  data-testid={`settings-section-${s.id}`}
                >
                  <Icon size={12} strokeWidth={ICON_DEFAULTS.strokeWidth} />
                  {s.label}
                </button>
              );
            })}
          </div>
        </Card>
        <Card eyebrow="first-run flow" title="Onboarding">
          <p className="m-0 text-[length:var(--font-size-sm)] text-[color:var(--text-muted)]">
            {hosted
              ? "Walk through the four-step setup again (providers, brand, first run, schedule)."
              : "Walk through the five-step setup again (init, providers, brand, first run, schedule)."}
          </p>
          <div className="mt-[10px]">
            <Button
              variant="secondary"
              size="sm"
              onClick={rerunOnboarding}
              leadingIcon={
                <Sparkles
                  size={11}
                  strokeWidth={ICON_DEFAULTS.strokeWidth}
                />
              }
              data-testid="rerun-onboarding"
            >
              Re-run onboarding
            </Button>
          </div>
        </Card>
      </div>
      <div>
        {section === "projects" && <ProjectsSection />}
        {section === "providers" && <ProvidersSection />}
        {section === "brand" && <BrandSection />}
        {section === "privacy" && <PrivacySection />}
        {section === "deploy" && <DeploySection />}
        {section === "extract" && <ExtractorsSection />}
        {section === "team" && <TeamSection />}
        {!hosted && section === "billing" && <BillingSection />}
        {hosted && section === "billing" && access.billingRead && (
          <HostedBillingSection access={access} returned={returned} />
        )}
        {hosted && section === "provider-keys" && access.keyList && (
          <HostedProviderKeysSection access={access} />
        )}
        {hosted && section === "analytics-keys" && access.keyList && (
          <HostedAnalyticsKeysSection access={access} />
        )}
      </div>
    </section>
  );
}
