"use client";

// Hosted billing screen (Story 66.7): plan, Run Credit balance, top-ups and
// the billing portal. Every figure comes from GET /v1/billing/credits. No
// price is shown: the API returns none, and Stripe shows it before payment.

import { useEffect, useRef, useState } from "react";

import { Button } from "@/components/ui/button";
import { Card } from "@/components/ui/card";
import type { SettingsAccess } from "@/lib/settings/access";
import {
  credits,
  explain,
  formatCredits,
  formatDate,
  isRoleRefusal,
  redirectTarget,
  settingsFetch,
  titleCase,
} from "@/lib/settings/client";

import { bodyText, Detail, Field, fieldClass, Note, useWriteGuard } from "./hosted-shared";

interface Credits {
  plan?: unknown;
  monthly_remaining_qcr?: unknown;
  topup_remaining_qcr?: unknown;
  total_remaining_qcr?: unknown;
  monthly_remaining_credits?: unknown;
  topup_remaining_credits?: unknown;
  total_remaining_credits?: unknown;
  monthly_reset_at?: unknown;
  auto_topup_sku?: unknown;
}

type Load =
  | { kind: "loading" }
  | { kind: "ready"; credits: Credits }
  | { kind: "forbidden" }
  | { kind: "error"; text: string };

/** The plans POST /v1/billing/checkout accepts. */
const PLANS = ["starter", "pro", "agency"] as const;

/**
 * The credit packs POST /v1/billing/credit-packs/checkout accepts. The size is
 * part of each pack's identifier; the price is not known here.
 */
const PACKS = [
  { sku: "boost_750", name: "Boost", size: "750 Run Credits" },
  { sku: "growth_2400", name: "Growth", size: "2,400 Run Credits" },
  { sku: "agency_6800", name: "Agency", size: "6,800 Run Credits" },
] as const;

const packName = (sku: string): string => {
  const pack = PACKS.find((p) => p.sku === sku);
  return pack ? `${pack.name} (${pack.size})` : sku;
};

export interface HostedBillingProps {
  access: SettingsAccess;
  /** Set when Stripe sent the user back here. */
  returned?: "success" | "cancelled" | null;
  /** Where the browser is sent. Replaced in tests. */
  navigate?: (url: string) => void;
  /** How long the buttons wait for the browser to leave. Shortened in tests. */
  leavingMs?: number;
}

/**
 * How long the buttons stay off after the browser was sent to the payment
 * page. A browser reports nothing when the user stops that page load, so a
 * page that is still here after this long is taken as not leaving.
 */
export const LEAVING_MS = 20_000;

export function HostedBillingSection({
  access,
  returned = null,
  navigate = (url) => window.location.assign(url),
  leavingMs = LEAVING_MS,
}: HostedBillingProps) {
  const [load, setLoad] = useState<Load>({ kind: "loading" });
  const [plan, setPlan] = useState<(typeof PLANS)[number]>("starter");
  const [interval, setBillingInterval] = useState<"month" | "year">("month");
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const guard = useWriteGuard();
  // Set while the browser is on its way to the payment page.
  const leaving = useRef<ReturnType<typeof setTimeout> | null>(null);

  useEffect(() => {
    /** The request that sent the browser away is over: the buttons work again. */
    const release = () => {
      if (leaving.current !== null) clearTimeout(leaving.current);
      leaving.current = null;
      guard.end();
      setBusy(null);
    };
    // A browser can bring this page back as it was left (the Back button on
    // the payment page).
    const restored = (event: PageTransitionEvent) => {
      if (event.persisted) release();
    };
    window.addEventListener("pageshow", restored);
    return () => {
      window.removeEventListener("pageshow", restored);
      if (leaving.current !== null) clearTimeout(leaving.current);
      leaving.current = null;
    };
  }, [guard]);

  useEffect(() => {
    let cancelled = false;
    settingsFetch<Credits>("/api/billing/credits").then((result) => {
      if (cancelled) return;
      if (result.ok && result.data) setLoad({ kind: "ready", credits: result.data });
      else if (isRoleRefusal(result)) setLoad({ kind: "forbidden" });
      else setLoad({ kind: "error", text: explain(result) });
    });
    return () => {
      cancelled = true;
    };
  }, []);

  /**
   * Ask the API for a Stripe page and go to exactly the address it returns.
   * One request at a time: a second click, on this or any other button, does
   * nothing until the first is refused or the browser has left.
   */
  async function open(action: string, path: string, body: unknown, field: "checkout_url" | "portal_url") {
    if (!guard.begin()) return;
    setBusy(action);
    setError(null);
    const result = await settingsFetch<Record<string, unknown>>(path, { method: "POST", body });
    // The user left billing while this was running: send them nowhere.
    if (!guard.shown()) {
      guard.end();
      return;
    }
    const url = result.ok ? redirectTarget(result.data?.[field]) : null;
    if (!url) {
      guard.end();
      setBusy(null);
      setError(
        result.ok ? "The billing service did not return a page to continue on. Try again." : explain(result),
      );
      return;
    }
    // The slot is kept: the browser is leaving for the payment page.
    navigate(url);
    // Unless it does not. The user can stop the page load (Esc, or the stop
    // button), and no event says so. If this page is still shown after a
    // while, the buttons work again instead of staying off until a reload.
    leaving.current = setTimeout(() => {
      leaving.current = null;
      if (!guard.shown()) return;
      guard.end();
      setBusy(null);
    }, leavingMs);
  }

  if (load.kind === "loading") {
    return (
      <Card eyebrow="Citation Intelligence" title="Billing">
        <Note testId="billing-loading">Loading billing…</Note>
      </Card>
    );
  }
  if (load.kind === "forbidden") {
    return (
      <Card eyebrow="Citation Intelligence" title="Billing">
        <Note testId="billing-forbidden">
          Your role does not include billing. Ask an Owner or a Billing member of this organization.
        </Note>
      </Card>
    );
  }
  if (load.kind === "error") {
    return (
      <Card eyebrow="Citation Intelligence" title="Billing">
        <Note tone="error" testId="billing-error">
          Billing could not be loaded. {load.text}
        </Note>
      </Card>
    );
  }

  const data = load.credits;
  const planName = typeof data.plan === "string" && data.plan ? data.plan : null;
  const resets = formatDate(data.monthly_reset_at);
  const autoTopUp = typeof data.auto_topup_sku === "string" ? data.auto_topup_sku : null;
  const canAct = access.billingUpdate || access.billingPortal;

  return (
    <div className="flex flex-col gap-[16px]" data-testid="hosted-billing">
      {returned === "success" && (
        <Note testId="billing-returned">
          You are back from checkout. The plan and balance below update once the payment is confirmed.
        </Note>
      )}
      {returned === "cancelled" && <Note testId="billing-returned">Checkout was cancelled. Nothing was bought.</Note>}

      <Card eyebrow="Citation Intelligence" title="Plan and Run Credits">
        <dl className="m-0">
          <Detail label="Plan" testId="billing-plan">
            {planName ? titleCase(planName) : "Not reported"}
          </Detail>
          <Detail label="Monthly Run Credits remaining" testId="billing-monthly">
            {formatCredits(credits(data.monthly_remaining_credits, data.monthly_remaining_qcr))}
          </Detail>
          <Detail label="Top-up Run Credits remaining" testId="billing-topup">
            {formatCredits(credits(data.topup_remaining_credits, data.topup_remaining_qcr))}
          </Detail>
          <Detail label="Total Run Credits remaining" testId="billing-total">
            {formatCredits(credits(data.total_remaining_credits, data.total_remaining_qcr))}
          </Detail>
          {resets && <Detail label="Monthly credits reset on">{resets}</Detail>}
          {autoTopUp && <Detail label="Automatic top-up">{packName(autoTopUp)}</Detail>}
        </dl>
        {!canAct && (
          <div className="mt-[12px]">
            <Note testId="billing-read-only">
              You can view billing but not change it. An Owner or a Billing member can change the plan, buy Run
              Credits and open the billing portal.
            </Note>
          </div>
        )}
      </Card>

      {error && (
        <Note tone="error" testId="billing-action-error">
          {error}
        </Note>
      )}

      {access.billingUpdate && planName === "free" && (
        <Card title="Choose a plan">
          <div className="flex flex-col gap-[12px]">
            <div className="grid gap-[12px] sm:grid-cols-2">
              <Field label="Plan">
                <select
                  className={fieldClass}
                  value={plan}
                  disabled={busy !== null}
                  onChange={(event) => setPlan(event.target.value as (typeof PLANS)[number])}
                  data-testid="billing-plan-choice"
                >
                  {PLANS.map((name) => (
                    <option key={name} value={name}>
                      {titleCase(name)}
                    </option>
                  ))}
                </select>
              </Field>
              <Field label="Billed">
                <select
                  className={fieldClass}
                  value={interval}
                  disabled={busy !== null}
                  onChange={(event) => setBillingInterval(event.target.value as "month" | "year")}
                  data-testid="billing-interval-choice"
                >
                  <option value="month">Monthly</option>
                  <option value="year">Annually</option>
                </select>
              </Field>
            </div>
            <p className={bodyText}>The price is shown on the secure checkout page before you pay.</p>
            <div>
              <Button
                variant="primary"
                disabled={busy !== null}
                onClick={() => open("plan", "/api/billing/checkout", { plan, interval }, "checkout_url")}
                data-testid="billing-plan-checkout"
              >
                {busy === "plan" ? "Opening checkout…" : "Continue to checkout"}
              </Button>
            </div>
          </div>
        </Card>
      )}

      {access.billingUpdate && (
        <Card title="Buy Run Credits">
          <p className={bodyText}>
            Top-up credits are used after the monthly credits run out. The price is shown on the secure checkout
            page before you pay.
          </p>
          <ul className="m-0 mt-[12px] flex list-none flex-col gap-[8px] p-0">
            {PACKS.map((pack) => (
              <li
                key={pack.sku}
                className="flex flex-wrap items-center justify-between gap-[8px] border border-[color:var(--hairline)] px-[10px] py-[8px]"
              >
                <span className="text-[length:var(--font-size-sm)] text-[color:var(--text)]">
                  {pack.name} · {pack.size}
                </span>
                <Button
                  size="sm"
                  disabled={busy !== null}
                  aria-label={`Buy ${pack.name}, ${pack.size}`}
                  onClick={() =>
                    open(pack.sku, "/api/billing/credit-packs/checkout", { pack_sku: pack.sku }, "checkout_url")
                  }
                  data-testid={`billing-buy-${pack.sku}`}
                >
                  {busy === pack.sku ? "Opening checkout…" : "Buy"}
                </Button>
              </li>
            ))}
          </ul>
        </Card>
      )}

      {access.billingPortal && (
        <Card title="Payment details and invoices">
          <p className={bodyText}>
            Change or cancel the plan, update the payment method and download invoices in the billing portal.
          </p>
          <div className="mt-[12px]">
            <Button
              disabled={busy !== null}
              onClick={() => open("portal", "/api/billing/portal", {}, "portal_url")}
              data-testid="billing-portal"
            >
              {busy === "portal" ? "Opening the billing portal…" : "Manage billing"}
            </Button>
          </div>
        </Card>
      )}
    </div>
  );
}
