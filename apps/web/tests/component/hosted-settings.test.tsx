// Story 66.7: the hosted settings screens for billing, project provider keys
// and analytics model keys, by role and by plan, and self-host left as it was.
//
// The browser's `fetch` is answered by the same fake the route tests use
// (tests/support/fake-settings.mjs), so the screens meet the API's own order of
// refusals: role first, then plan, then input.

import { readFileSync } from "node:fs";

import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { HostedAnalyticsKeysSection } from "@/app/settings/_components/hosted-analytics-keys";
import { HostedBillingSection, LEAVING_MS } from "@/app/settings/_components/hosted-billing";
import { HostedProviderKeysSection } from "@/app/settings/_components/hosted-provider-keys";
import SettingsPage from "@/app/settings/page";
import { HostedProvider } from "@/components/auth/hosted-context";
import { accessFor, analyticsKeyWrites, NO_ACCESS, ROLES, type Role } from "@/lib/settings/access";
import { explain, redirectTarget } from "@/lib/settings/client";

import { providerKeysPath } from "@/lib/settings/bff";

import { createSettingsState, handleSettings, projectIdOf, projectUuidOf } from "../support/fake-settings.mjs";

vi.mock("next/navigation", () => ({
  usePathname: () => "/settings",
  useRouter: () => ({ push: vi.fn(), refresh: vi.fn(), replace: vi.fn() }),
  useSearchParams: () => new URLSearchParams(),
}));

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  window.localStorage.clear();
  window.sessionStorage.clear();
  window.history.replaceState(null, "", "/");
});

const ORG = "org_test_a";
const PROJECTS = ["alpha-brand", "alpha-second"];
const SECRET = "sk-test-NEVER-SHOWN-0123456789wxyz";
const NEXT_SECRET = "sk-test-NEVER-SHOWN-9876543210abcd";

type Plan = "free" | "starter" | "pro" | "agency" | "enterprise";
type Answer = { status: number; body?: unknown } | null;

interface Call {
  method: string;
  path: string;
  body: string;
  /** The API path this app's route calls for it, when it calls one. */
  upstream?: string;
}

interface Control {
  override: ((call: Call) => Answer) | null;
  /** A request waits for the promise this returns before it is answered. */
  gate: ((call: Call) => Promise<void> | null) | null;
}

/**
 * Keep the matching requests unanswered until the returned function is called.
 * A held write has not reached the API yet: it lands when it is let go.
 */
function hold(control: Control, match: (call: Call) => boolean): () => void {
  let release: () => void = () => {};
  const opened = new Promise<void>((resolve) => {
    release = resolve;
  });
  control.gate = (call) => (match(call) ? opened : null);
  return release;
}

/** Let the answers that are no longer held back reach the screen. */
const settle = () => act(() => new Promise<void>((resolve) => setTimeout(resolve, 20)));

/** The app's own routes, answered as the API would for this role and plan. */
function api({ role, plan = "agency" }: { role: Role | null; plan?: Plan }) {
  const state = createSettingsState();
  state.plans.org_test_a = plan;
  const calls: Call[] = [];
  /** Everything the browser was sent back. */
  const received: string[] = [];
  const control: Control = { override: null, gate: null };

  const answer = (status: number, body?: unknown) => {
    const text = body === undefined ? "" : JSON.stringify(body);
    received.push(text);
    return new Response(status === 204 ? null : text, { status });
  };
  /** The API's plain-text answers, relayed as they are. */
  const plain = (status: number, text: string) => {
    received.push(text);
    return new Response(text, { status });
  };

  vi.stubGlobal("fetch", async (input: RequestInfo | URL, init: RequestInit = {}) => {
    const url = new URL(String(input), "http://app.test");
    const call: Call = {
      method: init.method ?? "GET",
      path: `${url.pathname}${url.search}`,
      body: typeof init.body === "string" ? init.body : "",
    };
    calls.push(call);
    await control.gate?.(call);
    const overridden = control.override?.(call);
    if (overridden) return answer(overridden.status, overridden.body);
    if (url.pathname === "/api/settings/access") return answer(200, { role });
    if (url.pathname === "/api/setup/status") return answer(200, { api_keys: [] });
    if (url.pathname === "/api/projects/select") return answer(200, { name: "alpha-second" });
    if (url.pathname === "/api/projects") {
      // A Billing member cannot list projects.
      if (role === "billing") return answer(403, { error: "auth_forbidden" });
      return answer(200, { projects: PROJECTS.map((name) => ({ project_id: projectIdOf(name), name })) });
    }
    // The checkout route adds the return addresses itself (tests/unit/settings-bff.test.ts).
    const upstreamBody =
      url.pathname === "/api/billing/checkout"
        ? JSON.stringify({
            ...JSON.parse(call.body || "{}"),
            success_url: "https://app.test/settings?section=billing&checkout=success",
            cancel_url: "https://app.test/settings?section=billing&checkout=cancelled",
          })
        : call.body;
    // The provider-key route rewrites the project id, with the route's own
    // function; every other route calls the API path of the same name.
    const keysOfProject = /^\/api\/projects\/([^/]+)\/providers\/byo-key$/.exec(url.pathname);
    const upstream = keysOfProject
      ? providerKeysPath(decodeURIComponent(keysOfProject[1]))
      : url.pathname.replace(/^\/api\//, "/v1/");
    if (upstream === null) return answer(404, { error: "project_not_found", message: "Project not found." });
    call.upstream = upstream;
    const settled = handleSettings(
      { method: call.method, path: upstream, search: url.search, body: upstreamBody },
      { org_id: ORG, role: role ?? undefined },
      PROJECTS,
      state,
    );
    if (settled?.text !== undefined) return plain(settled.status, settled.text);
    return settled ? answer(settled.status, settled.body) : answer(200, {});
  });

  return { calls, received, state, control };
}

/** Store something as an Owner would, before the screen under test loads. */
function seed(state: ReturnType<typeof createSettingsState>, path: string, body: unknown) {
  const done = handleSettings(
    { method: "POST", path, search: "", body: JSON.stringify(body) },
    { org_id: ORG, role: "owner" },
    PROJECTS,
    state,
  );
  expect(done?.status).toBeLessThan(300);
}

const seedProviderKey = (state: ReturnType<typeof createSettingsState>, project = "alpha-second") =>
  seed(state, `/v1/projects/${projectUuidOf(project)}/providers/byo-key`, { provider: "anthropic", api_key: SECRET });

const seedAnalytics = (state: ReturnType<typeof createSettingsState>) =>
  seed(state, "/v1/analytics/byok", { base_url: "https://llm.example.test/v1", model: "model-a", api_key: SECRET });

/** The secret is nowhere a later reader could find it. */
function expectSecretGone(received: string[], secret = SECRET) {
  expect(document.body.textContent).not.toContain(secret);
  expect(document.body.innerHTML).not.toContain(secret);
  for (const input of Array.from(document.querySelectorAll("input"))) {
    expect(input.value).not.toContain(secret);
  }
  expect(received.join("\n")).not.toContain(secret);
  expect(JSON.stringify({ ...window.localStorage })).not.toContain(secret);
  expect(JSON.stringify({ ...window.sessionStorage })).not.toContain(secret);
  expect(document.cookie).not.toContain(secret);
}

const buttons = (name: RegExp) => screen.queryAllByRole("button", { name });
const PRICE = /[$€£]\s?\d|\d\s?(USD|EUR|GBP)\b|\bper (month|year)\b/i;

// ───────────────────────────────── roles ─────────────────────────────────

describe("the role matrix the screens follow", () => {
  it("matches the API's capability rows", () => {
    expect(accessFor("owner")).toEqual({
      billingRead: true,
      billingUpdate: true,
      billingPortal: true,
      keyList: true,
      keyCreate: true,
      keyRevoke: true,
      orgUpdate: true,
    });
    // Admin: billing read-only.
    expect(accessFor("admin")).toMatchObject({ billingRead: true, billingUpdate: false, billingPortal: false });
    expect(accessFor("admin")).toMatchObject({ keyList: true, keyCreate: true, keyRevoke: true, orgUpdate: true });
    // Billing: billing only.
    expect(accessFor("billing")).toEqual({ ...NO_ACCESS, billingRead: true, billingUpdate: true, billingPortal: true });
    // Operator: keys, no billing, no organization-wide change.
    expect(accessFor("operator")).toEqual({ ...NO_ACCESS, keyList: true, keyCreate: true, keyRevoke: true });
    // Viewer: key metadata only.
    expect(accessFor("viewer")).toEqual({ ...NO_ACCESS, keyList: true });
  });

  // `byok_gate`, `byok_read_gate` and `use_managed_default` in
  // apps/api/src/routes/analytics_agent.rs, and the fake API that stands in for them.
  it.each(ROLES)("agrees with the analytics key gates for a %s", (role) => {
    const access = accessFor(role);
    const all = role === "owner" || role === "admin";
    expect(analyticsKeyWrites(access)).toEqual({ set: all, remove: all, useDefault: all });
    const allowed = (method: string, path: string) => {
      const state = createSettingsState();
      seedAnalytics(state);
      const body = JSON.stringify({ base_url: "https://llm.example.test/v1", model: "m", api_key: SECRET });
      const answer = handleSettings({ method, path, search: "", body }, { org_id: ORG, role }, PROJECTS, state);
      if (answer?.status === 403) expect(answer.body).toEqual({ error: "auth_forbidden" });
      return answer?.status !== 403;
    };
    expect(allowed("GET", "/v1/analytics/byok")).toBe(access.keyList);
    expect(allowed("POST", "/v1/analytics/byok")).toBe(all);
    expect(allowed("DELETE", "/v1/analytics/byok")).toBe(all);
    expect(allowed("POST", "/v1/analytics/byok/use-managed-default")).toBe(all);
  });

  it.each([undefined, null, "", "superuser", "OWNER", 7, {}])("offers nothing for the role %j", (role) => {
    expect(accessFor(role)).toEqual(NO_ACCESS);
  });
});

describe("settings navigation when hosted", () => {
  const BASE = ["projects", "providers", "brand"];
  const sections = () =>
    screen.getAllByTestId(/^settings-section-/).map((node) => node.dataset.testid?.replace("settings-section-", ""));
  const open = () =>
    render(
      <HostedProvider hosted>
        <SettingsPage />
      </HostedProvider>,
    );

  it.each<[Role, string[]]>([
    ["owner", [...BASE, "provider-keys", "analytics-keys", "billing"]],
    ["admin", [...BASE, "provider-keys", "analytics-keys", "billing"]],
    ["billing", [...BASE, "billing"]],
    ["operator", [...BASE, "provider-keys", "analytics-keys"]],
    ["viewer", [...BASE, "provider-keys", "analytics-keys"]],
  ])("offers a %s exactly the screens the role can read", async (role, expected) => {
    api({ role });
    open();
    await waitFor(() => expect(sections()).toEqual(expected));
  });

  it("offers nothing more while the role is unknown", async () => {
    const { calls } = api({ role: null });
    open();
    await waitFor(() => expect(calls.some((c) => c.path === "/api/settings/access")).toBe(true));
    await waitFor(() => expect(calls.some((c) => c.path === "/api/projects")).toBe(true));
    expect(sections()).toEqual(BASE);
  });

  it("opens a Billing member on billing, with actions and no key screens", async () => {
    api({ role: "billing" });
    open();
    expect(await screen.findByTestId("hosted-billing")).toBeInTheDocument();
    expect(screen.getByTestId("billing-portal")).toBeInTheDocument();
    expect(screen.queryByTestId("settings-section-provider-keys")).toBeNull();
    expect(screen.queryByTestId("settings-section-analytics-keys")).toBeNull();
  });

  it("shows an Operator the key screens and no billing", async () => {
    const { calls } = api({ role: "operator" });
    window.history.replaceState(null, "", "/settings?section=billing");
    open();
    fireEvent.click(await screen.findByTestId("settings-section-provider-keys"));
    expect(await screen.findByTestId("provider-keys-form")).toBeInTheDocument();
    expect(screen.queryByTestId("settings-section-billing")).toBeNull();
    expect(screen.queryByTestId("hosted-billing")).toBeNull();
    expect(calls.some((c) => c.path.startsWith("/api/billing"))).toBe(false);
  });

  it("opens billing after a return from checkout", async () => {
    api({ role: "owner" });
    window.history.replaceState(null, "", "/settings?section=billing&checkout=success");
    open();
    expect(await screen.findByTestId("billing-returned")).toHaveTextContent("back from checkout");
  });

  it("replaces the self-host billing text", async () => {
    api({ role: "owner" });
    open();
    fireEvent.click(await screen.findByTestId("settings-section-billing"));
    expect(await screen.findByTestId("hosted-billing")).toBeInTheDocument();
    expect(screen.queryByText(/No billing in local mode/)).toBeNull();
    expect(screen.queryByText(/self-hosted/i)).toBeNull();
  });
});

// ─────────────────────────────── self-host ───────────────────────────────

describe("self-host settings", () => {
  const open = () =>
    render(
      <HostedProvider hosted={false}>
        <SettingsPage />
      </HostedProvider>,
    );

  it("keeps its eight sections and the same billing and providers sections", async () => {
    const { calls } = api({ role: "owner" });
    open();
    expect(screen.getAllByTestId(/^settings-section-/).map((node) => node.textContent)).toEqual([
      "Projects",
      "Providers & keys",
      "Brand & competitors",
      "Privacy posture",
      "Deployment",
      "Extractors",
      "Team & roles",
      "Billing",
    ]);
    expect(screen.getByTestId("settings-page").className).toBe("grid gap-[12px] [grid-template-columns:200px_1fr]");

    fireEvent.click(screen.getByTestId("settings-section-billing"));
    expect(screen.getByText("Anseo is free, self-hosted, MIT-licensed.")).toBeInTheDocument();
    expect(screen.getByText(/No billing in local mode/)).toBeInTheDocument();

    fireEvent.click(screen.getByTestId("settings-section-providers"));
    expect(await screen.findByTestId("settings-providers")).toBeInTheDocument();
    expect(await screen.findByText(/No providers configured yet\. Add a key above/)).toBeInTheDocument();

    for (const hostedOnly of ["hosted-billing", "hosted-provider-keys", "hosted-analytics-keys", "provider-keys-unused"]) {
      expect(screen.queryByTestId(hostedOnly)).toBeNull();
    }
    expect(screen.queryByTestId("settings-section-provider-keys")).toBeNull();
    expect(screen.queryByTestId("settings-section-analytics-keys")).toBeNull();
    // The hosted routes are never asked.
    expect(calls.filter((c) => /\/api\/(settings|billing|analytics\/byok)|byo-key/.test(c.path))).toEqual([]);
  });
});

// ──────────────────────────────── billing ────────────────────────────────

describe("billing screen", () => {
  const show = (role: Role, navigate = vi.fn()) => {
    render(<HostedBillingSection access={accessFor(role)} navigate={navigate} />);
    return navigate;
  };

  it("shows the plan and the Run Credit balance from the API, and no price", async () => {
    api({ role: "owner", plan: "agency" });
    show("owner");
    expect(screen.getByTestId("billing-loading")).toBeInTheDocument();
    expect(await screen.findByTestId("billing-plan")).toHaveTextContent("Agency");
    expect(screen.getByTestId("billing-monthly")).toHaveTextContent("12,000");
    expect(screen.getByTestId("billing-topup")).toHaveTextContent("2,400");
    expect(screen.getByTestId("billing-total")).toHaveTextContent("14,400");
    expect(screen.getByText("Jan 15, 2027")).toBeInTheDocument();
    expect(screen.getByTestId("hosted-billing").textContent).not.toMatch(PRICE);
  });

  it("converts quarter-credits when the API reports only those", async () => {
    const { control } = api({ role: "owner" });
    control.override = (call) =>
      call.path === "/api/billing/credits"
        ? { status: 200, body: { plan: "starter", monthly_remaining_qcr: 3210, topup_remaining_qcr: 0, total_remaining_qcr: 3210 } }
        : null;
    show("owner");
    expect(await screen.findByTestId("billing-monthly")).toHaveTextContent("802.5");
    expect(screen.getByTestId("billing-total")).toHaveTextContent("802.5");
  });

  it.each<[Role]>([["owner"], ["billing"]])("lets a %s buy a credit pack at the address the API returns", async (role) => {
    const { calls } = api({ role });
    const navigate = show(role);
    fireEvent.click(await screen.findByTestId("billing-buy-growth_2400"));
    await waitFor(() => expect(navigate).toHaveBeenCalledTimes(1));
    expect(navigate).toHaveBeenCalledWith("https://checkout.stripe.test/c/pay/cs_test_pack_growth_2400");
    const sent = calls.find((c) => c.path === "/api/billing/credit-packs/checkout");
    expect(sent?.method).toBe("POST");
    expect(JSON.parse(sent?.body ?? "{}")).toEqual({ pack_sku: "growth_2400" });
  });

  it.each<[Role]>([["owner"], ["billing"]])("lets a %s open the billing portal at the address the API returns", async (role) => {
    api({ role });
    const navigate = show(role);
    fireEvent.click(await screen.findByTestId("billing-portal"));
    await waitFor(() => expect(navigate).toHaveBeenCalledWith(`https://billing.stripe.test/p/session/test_${ORG}`));
  });

  it("starts a plan checkout on the Free plan, and sends no address of its own", async () => {
    const { calls } = api({ role: "owner", plan: "free" });
    const navigate = show("owner");
    fireEvent.change(await screen.findByTestId("billing-plan-choice"), { target: { value: "pro" } });
    fireEvent.click(screen.getByTestId("billing-plan-checkout"));
    await waitFor(() => expect(navigate).toHaveBeenCalledWith("https://checkout.stripe.test/c/pay/cs_test_plan_pro_month"));
    const sent = calls.find((c) => c.path === "/api/billing/checkout");
    expect(JSON.parse(sent?.body ?? "{}")).toEqual({ plan: "pro", interval: "month" });
  });

  it("sends a subscribed organization to the portal instead of a second checkout", async () => {
    api({ role: "owner", plan: "pro" });
    show("owner");
    await screen.findByTestId("billing-portal");
    expect(screen.queryByTestId("billing-plan-checkout")).toBeNull();
  });

  it("explains a refused checkout and goes nowhere", async () => {
    api({ role: "owner", plan: "free" });
    const navigate = show("owner");
    fireEvent.change(await screen.findByTestId("billing-interval-choice"), { target: { value: "year" } });
    fireEvent.click(screen.getByTestId("billing-plan-checkout"));
    expect(await screen.findByTestId("billing-action-error")).toHaveTextContent("Annual billing is not available");
    fireEvent.click(screen.getByTestId("billing-portal"));
    await waitFor(() =>
      expect(screen.getByTestId("billing-action-error")).toHaveTextContent("Complete a checkout first"),
    );
    expect(navigate).not.toHaveBeenCalled();
  });

  it.each([
    ["no address", {}],
    ["a script address", { checkout_url: "javascript:alert(1)" }],
    ["a plain-http address", { checkout_url: "http://checkout.example/pay" }],
    ["an address with credentials", { checkout_url: "https://user:pw@checkout.example/pay" }],
    ["a relative path", { checkout_url: "/pay" }],
    ["a non-string", { checkout_url: 7 }],
  ])("does not leave the page when the API returns %s", async (_, body) => {
    const { control } = api({ role: "owner" });
    control.override = (call) => (call.path === "/api/billing/credit-packs/checkout" ? { status: 200, body } : null);
    const navigate = show("owner");
    fireEvent.click(await screen.findByTestId("billing-buy-boost_750"));
    expect(await screen.findByTestId("billing-action-error")).toHaveTextContent("did not return a page");
    expect(navigate).not.toHaveBeenCalled();
  });

  it("goes only to the returned address, unchanged", async () => {
    const returned = "https://checkout.stripe.test/c/pay/cs_test_1?prefilled=a%20b#frag";
    const { control } = api({ role: "owner" });
    control.override = (call) =>
      call.path === "/api/billing/portal" ? { status: 200, body: { portal_url: returned } } : null;
    const navigate = show("owner");
    fireEvent.click(await screen.findByTestId("billing-portal"));
    await waitFor(() => expect(navigate).toHaveBeenCalledWith(returned));
    expect(redirectTarget(returned)).toBe(returned);
  });

  // Round 1 audit, the D1 class: one request at a time, and no result applied
  // after the screen it was started on is gone.
  describe("when a checkout or the portal is already being opened", () => {
    const posts = (calls: Call[]) => calls.filter((c) => c.method === "POST");

    it("starts one checkout when a pack is clicked twice at the same moment", async () => {
      const { control, calls } = api({ role: "owner" });
      const navigate = show("owner");
      const buy = await screen.findByTestId("billing-buy-growth_2400");
      const release = hold(control, (c) => c.method === "POST");
      // Every click arrives before the screen has drawn again.
      act(() => {
        buy.click();
        buy.click();
        screen.getByTestId("billing-buy-boost_750").click();
        screen.getByTestId("billing-portal").click();
      });
      for (const button of screen.getAllByRole("button")) expect(button).toBeDisabled();
      fireEvent.click(buy);
      fireEvent.click(screen.getByTestId("billing-portal"));
      release();
      await waitFor(() => expect(navigate).toHaveBeenCalledTimes(1));
      await settle();
      expect(navigate).toHaveBeenCalledTimes(1);
      expect(navigate).toHaveBeenCalledWith("https://checkout.stripe.test/c/pay/cs_test_pack_growth_2400");
      expect(posts(calls).map((c) => c.path)).toEqual(["/api/billing/credit-packs/checkout"]);
      // The browser is leaving: nothing else can be started.
      for (const button of screen.getAllByRole("button")) expect(button).toBeDisabled();
    });

    it("starts one plan checkout, for the plan chosen when it was clicked", async () => {
      const { control, calls } = api({ role: "owner", plan: "free" });
      const navigate = show("owner");
      fireEvent.change(await screen.findByTestId("billing-plan-choice"), { target: { value: "pro" } });
      const release = hold(control, (c) => c.method === "POST");
      const start = screen.getByTestId("billing-plan-checkout");
      act(() => {
        start.click();
        start.click();
      });
      // The choice cannot be changed under a checkout that is already on its way.
      expect(screen.getByTestId("billing-plan-choice")).toBeDisabled();
      expect(screen.getByTestId("billing-interval-choice")).toBeDisabled();
      release();
      await waitFor(() => expect(navigate).toHaveBeenCalledTimes(1));
      expect(navigate).toHaveBeenCalledWith("https://checkout.stripe.test/c/pay/cs_test_plan_pro_month");
      expect(posts(calls)).toHaveLength(1);
    });

    it("opens the portal once when it is clicked twice at the same moment", async () => {
      const { control, calls } = api({ role: "billing" });
      const navigate = show("billing");
      const portal = await screen.findByTestId("billing-portal");
      const release = hold(control, (c) => c.method === "POST");
      act(() => {
        portal.click();
        portal.click();
      });
      release();
      await waitFor(() => expect(navigate).toHaveBeenCalledTimes(1));
      await settle();
      expect(navigate).toHaveBeenCalledTimes(1);
      expect(posts(calls).map((c) => c.path)).toEqual(["/api/billing/portal"]);
    });

    it("allows another try after a refusal", async () => {
      const { calls } = api({ role: "owner", plan: "free" });
      const navigate = show("owner");
      fireEvent.click(await screen.findByTestId("billing-portal"));
      expect(await screen.findByTestId("billing-action-error")).toHaveTextContent("Complete a checkout first");
      fireEvent.click(screen.getByTestId("billing-buy-boost_750"));
      await waitFor(() => expect(navigate).toHaveBeenCalledTimes(1));
      expect(posts(calls)).toHaveLength(2);
    });

    it("goes nowhere when the answer arrives after billing was left", async () => {
      const { control, calls } = api({ role: "owner" });
      const navigate = vi.fn();
      const { unmount } = render(<HostedBillingSection access={accessFor("owner")} navigate={navigate} />);
      const release = hold(control, (c) => c.method === "POST");
      fireEvent.click(await screen.findByTestId("billing-buy-growth_2400"));
      unmount();
      release();
      await settle();
      expect(posts(calls)).toHaveLength(1);
      expect(navigate).not.toHaveBeenCalled();
    });

    it("works again when the browser brings the page back from the payment page", async () => {
      const { calls } = api({ role: "owner" });
      const navigate = show("owner");
      fireEvent.click(await screen.findByTestId("billing-portal"));
      await waitFor(() => expect(navigate).toHaveBeenCalledTimes(1));
      expect(screen.getByTestId("billing-portal")).toBeDisabled();
      // An ordinary page load changes nothing.
      act(() => {
        window.dispatchEvent(Object.assign(new Event("pageshow"), { persisted: false }));
      });
      expect(screen.getByTestId("billing-portal")).toBeDisabled();
      act(() => {
        window.dispatchEvent(Object.assign(new Event("pageshow"), { persisted: true }));
      });
      expect(screen.getByTestId("billing-portal")).toBeEnabled();
      fireEvent.click(screen.getByTestId("billing-portal"));
      await waitFor(() => expect(navigate).toHaveBeenCalledTimes(2));
      expect(posts(calls)).toHaveLength(2);
    });

    // Round 2 audit: the user stops the page load after the redirect started.
    // No event reports that, so the buttons come back after a bounded wait.
    describe("when the browser does not leave after all", () => {
      const showFor = (leavingMs: number | undefined, navigate = vi.fn()) => {
        render(<HostedBillingSection access={accessFor("owner")} navigate={navigate} leavingMs={leavingMs} />);
        return navigate;
      };
      const wait = (ms: number) => act(() => new Promise<void>((resolve) => setTimeout(resolve, ms)));

      it("waits long enough for an ordinary page load", () => {
        expect(LEAVING_MS).toBeGreaterThanOrEqual(10_000);
        expect(LEAVING_MS).toBeLessThanOrEqual(60_000);
      });

      it("keeps the buttons off while the browser is leaving, then lets them work again", async () => {
        const { calls } = api({ role: "owner" });
        const navigate = showFor(300);
        fireEvent.click(await screen.findByTestId("billing-buy-growth_2400"));
        await waitFor(() => expect(navigate).toHaveBeenCalledTimes(1));
        // Still leaving: a click now starts nothing.
        await wait(60);
        for (const button of screen.getAllByRole("button")) expect(button).toBeDisabled();
        fireEvent.click(screen.getByTestId("billing-portal"));
        act(() => screen.getByTestId("billing-portal").click());
        expect(posts(calls)).toHaveLength(1);

        // The page is still here after the wait: the load was stopped.
        await waitFor(() => expect(screen.getByTestId("billing-portal")).toBeEnabled());
        for (const button of screen.getAllByRole("button")) expect(button).toBeEnabled();
        expect(screen.queryByTestId("billing-action-error")).toBeNull();
        fireEvent.click(screen.getByTestId("billing-portal"));
        await waitFor(() => expect(navigate).toHaveBeenCalledTimes(2));
        expect(posts(calls).map((c) => c.path)).toEqual(["/api/billing/credit-packs/checkout", "/api/billing/portal"]);
        // One request at a time still holds for the second try.
        for (const button of screen.getAllByRole("button")) expect(button).toBeDisabled();
      });

      it("keeps the buttons off for the whole default wait", async () => {
        api({ role: "owner" });
        const navigate = showFor(undefined);
        fireEvent.click(await screen.findByTestId("billing-portal"));
        await waitFor(() => expect(navigate).toHaveBeenCalledTimes(1));
        await wait(400);
        for (const button of screen.getAllByRole("button")) expect(button).toBeDisabled();
      });

      it("does not free a later request when the page came back first", async () => {
        const { control, calls } = api({ role: "owner" });
        const navigate = showFor(250);
        fireEvent.click(await screen.findByTestId("billing-portal"));
        await waitFor(() => expect(navigate).toHaveBeenCalledTimes(1));
        // Back from the payment page at once, and a new request that is slow.
        act(() => {
          window.dispatchEvent(Object.assign(new Event("pageshow"), { persisted: true }));
        });
        const release = hold(control, (c) => c.method === "POST");
        fireEvent.click(screen.getByTestId("billing-buy-boost_750"));
        // The first wait would have ended by now; it was cancelled.
        await wait(400);
        for (const button of screen.getAllByRole("button")) expect(button).toBeDisabled();
        act(() => screen.getByTestId("billing-portal").click());
        expect(posts(calls)).toHaveLength(2);
        release();
        await waitFor(() => expect(navigate).toHaveBeenCalledTimes(2));
      });

      it("does nothing once billing was left", async () => {
        api({ role: "owner" });
        const navigate = vi.fn();
        const errors = vi.spyOn(console, "error").mockImplementation(() => {});
        const { unmount } = render(
          <HostedBillingSection access={accessFor("owner")} navigate={navigate} leavingMs={50} />,
        );
        fireEvent.click(await screen.findByTestId("billing-portal"));
        await waitFor(() => expect(navigate).toHaveBeenCalledTimes(1));
        unmount();
        await wait(150);
        expect(errors).not.toHaveBeenCalled();
        errors.mockRestore();
      });
    });
  });

  it("is read-only for an Admin: figures, no checkout and no portal", async () => {
    const { calls } = api({ role: "admin" });
    show("admin");
    expect(await screen.findByTestId("billing-plan")).toHaveTextContent("Agency");
    expect(screen.getByTestId("billing-total")).toHaveTextContent("14,400");
    expect(screen.getByTestId("billing-read-only")).toHaveTextContent("view billing but not change it");
    expect(screen.queryAllByRole("button")).toEqual([]);
    expect(screen.queryByTestId("billing-portal")).toBeNull();
    expect(screen.queryByTestId("billing-plan-checkout")).toBeNull();
    expect(calls.every((c) => c.method === "GET")).toBe(true);
  });

  it.each<[Role]>([["operator"], ["viewer"]])("shows a %s no figures when the API refuses the read", async (role) => {
    api({ role });
    show(role);
    expect(await screen.findByTestId("billing-forbidden")).toBeInTheDocument();
    expect(screen.queryByTestId("billing-plan")).toBeNull();
    expect(screen.queryAllByRole("button")).toEqual([]);
  });

  it("says so when billing cannot be loaded", async () => {
    const { control } = api({ role: "owner" });
    control.override = (call) =>
      call.path === "/api/billing/credits" ? { status: 500, body: { error: "internal_error", message: "db down" } } : null;
    show("owner");
    const error = await screen.findByTestId("billing-error");
    expect(error).toHaveTextContent("Billing could not be loaded");
    expect(error).not.toHaveTextContent("db down");
    expect(screen.queryAllByRole("button")).toEqual([]);
  });
});

// ─────────────────────────── project provider keys ───────────────────────────

describe("project provider keys screen", () => {
  const show = (role: Role) => render(<HostedProviderKeysSection access={accessFor(role)} />);
  const keysOf = (project: string) => `/api/projects/${projectIdOf(project)}/providers/byo-key`;

  it("starts on the selected project and lists metadata only", async () => {
    const { state, received } = api({ role: "owner" });
    seedProviderKey(state);
    show("owner");
    const row = await screen.findByTestId("provider-key-anthropic");
    expect(screen.getByTestId("provider-keys-project")).toHaveValue(projectIdOf("alpha-second"));
    expect(row).toHaveTextContent("Anthropic");
    expect(row).toHaveTextContent("••••wxyz");
    expectSecretGone(received);
  });

  it.each<[Role]>([["owner"], ["admin"], ["operator"]])("lets a %s set, rotate and remove a key", async (role) => {
    const { calls, received } = api({ role });
    show(role);
    expect(await screen.findByTestId("provider-keys-none")).toBeInTheDocument();

    // Set.
    expect(screen.getByTestId("provider-keys-save")).toBeDisabled();
    fireEvent.change(screen.getByTestId("provider-keys-secret"), { target: { value: SECRET } });
    fireEvent.submit(screen.getByTestId("provider-keys-form"));
    const row = await screen.findByTestId("provider-key-openai");
    expect(row).toHaveTextContent("••••wxyz");
    expect(screen.getByTestId("provider-keys-saved")).toHaveTextContent("••••wxyz");
    expect(screen.getByTestId("provider-keys-secret")).toHaveValue("");
    const saved = calls.find((c) => c.method === "POST");
    expect(saved?.path).toBe(keysOf("alpha-second"));
    expect(JSON.parse(saved?.body ?? "{}")).toEqual({ provider: "openai", api_key: SECRET });
    // The screen sends the id as the list gave it (a ULID); the route's own
    // conversion makes it the UUID the API path reads, for every verb.
    const keyCalls = () => calls.filter((c) => c.path.includes("/providers/byo-key"));
    expect(projectIdOf("alpha-second")).toMatch(/^[0-7][0-9A-HJKMNP-TV-Z]{25}$/);
    expect(new Set(keyCalls().map((c) => c.upstream))).toEqual(
      new Set([`/v1/projects/${projectUuidOf("alpha-second")}/providers/byo-key`]),
    );
    expectSecretGone(received);

    // Rotate.
    fireEvent.click(screen.getByRole("button", { name: "Rotate the OpenAI key" }));
    expect(screen.getByTestId("provider-keys-secret")).toHaveFocus();
    expect(screen.getByTestId("provider-keys-save")).toHaveTextContent("Replace key");
    fireEvent.change(screen.getByTestId("provider-keys-secret"), { target: { value: NEXT_SECRET } });
    fireEvent.submit(screen.getByTestId("provider-keys-form"));
    await waitFor(() => expect(screen.getByTestId("provider-key-openai")).toHaveTextContent("••••abcd"));
    expect(screen.getAllByTestId(/^provider-key-/)).toHaveLength(1);
    expectSecretGone(received, NEXT_SECRET);

    // Remove, after confirming.
    fireEvent.click(screen.getByRole("button", { name: "Remove the OpenAI key" }));
    expect(calls.some((c) => c.method === "DELETE")).toBe(false);
    expect(screen.getByTestId("provider-keys-confirm-text")).toHaveTextContent(
      "Remove the OpenAI key from the project alpha-second?",
    );
    fireEvent.click(
      screen.getByRole("button", { name: "Confirm removal of the OpenAI key from the project alpha-second" }),
    );
    expect(await screen.findByTestId("provider-keys-none")).toBeInTheDocument();
    expect(screen.getByTestId("provider-keys-saved")).toHaveTextContent(
      "Removed the OpenAI key from the project alpha-second.",
    );
    expect(calls.find((c) => c.method === "DELETE")?.path).toBe(`${keysOf("alpha-second")}?provider=openai`);
    expect(keyCalls().map((c) => c.method)).toEqual(["GET", "POST", "GET", "POST", "GET", "DELETE", "GET"]);
    expect(new Set(keyCalls().map((c) => c.upstream))).toEqual(
      new Set([`/v1/projects/${projectUuidOf("alpha-second")}/providers/byo-key`]),
    );
  });

  // Round 1 audit, D1: a result for a project that is no longer selected is
  // never shown and never acted on.
  describe("when the project changes while something is still running", () => {
    const select = () => screen.getByTestId("provider-keys-project");
    const rows = () => screen.queryAllByTestId(/^provider-key-/).map((node) => node.dataset.testid);
    const readsOf = (calls: Call[], project: string) =>
      calls.filter((c) => c.method === "GET" && c.path === keysOf(project)).length;
    const seedKey = (state: ReturnType<typeof createSettingsState>, project: string, provider: string) =>
      seed(state, `/v1/projects/${projectUuidOf(project)}/providers/byo-key`, { provider, api_key: SECRET });
    const startSave = async () => {
      fireEvent.change(await screen.findByTestId("provider-keys-secret"), { target: { value: SECRET } });
      fireEvent.submit(screen.getByTestId("provider-keys-form"));
    };

    it("keeps the project select disabled until a save and its refresh are done", async () => {
      const { control } = api({ role: "owner" });
      show("owner");
      expect(await screen.findByTestId("provider-keys-none")).toBeInTheDocument();
      expect(select()).toBeEnabled();
      const release = hold(control, (c) => c.method === "POST");
      await startSave();
      expect(select()).toBeDisabled();
      expect(screen.getByTestId("provider-keys-save")).toHaveTextContent("Saving…");
      // The write is answered; the list is being read again.
      const releaseRead = hold(control, (c) => c.method === "GET");
      release();
      await waitFor(() => expect(screen.getByTestId("provider-keys-saved")).toBeInTheDocument());
      expect(select()).toBeDisabled();
      releaseRead();
      expect(await screen.findByTestId("provider-key-openai")).toBeInTheDocument();
      expect(select()).toBeEnabled();
    });

    it("keeps the project select disabled while a removal is running", async () => {
      const { state, control } = api({ role: "owner" });
      seedKey(state, "alpha-second", "openai");
      show("owner");
      fireEvent.click(await screen.findByRole("button", { name: "Remove the OpenAI key" }));
      const release = hold(control, (c) => c.method === "DELETE");
      fireEvent.click(screen.getByRole("button", { name: /^Confirm removal of the OpenAI key/ }));
      expect(select()).toBeDisabled();
      release();
      expect(await screen.findByTestId("provider-keys-none")).toBeInTheDocument();
      expect(select()).toBeEnabled();
    });

    it("ignores a save that finishes after another project was chosen", async () => {
      const { state, control, calls } = api({ role: "owner" });
      seedKey(state, "alpha-brand", "anthropic");
      show("owner");
      expect(await screen.findByTestId("provider-keys-none")).toBeInTheDocument();
      const release = hold(control, (c) => c.method === "POST");
      await startSave();
      // The select is disabled; the change is forced, as a second line of defence.
      fireEvent.change(select(), { target: { value: projectIdOf("alpha-brand") } });
      expect(await screen.findByTestId("provider-key-anthropic")).toBeInTheDocument();

      release();
      await waitFor(() => expect(select()).toBeEnabled());
      await settle();
      // The list and the message are the selected project's.
      expect(select()).toHaveValue(projectIdOf("alpha-brand"));
      expect(rows()).toEqual(["provider-key-anthropic"]);
      expect(screen.queryByTestId("provider-keys-saved")).toBeNull();
      expect(screen.queryByTestId("provider-keys-action-error")).toBeNull();
      // The other project was not read again on the late answer.
      expect(readsOf(calls, "alpha-second")).toBe(1);
      expectSecretGone([]);

      // The write itself happened, where it was sent.
      fireEvent.change(select(), { target: { value: projectIdOf("alpha-second") } });
      expect(await screen.findByTestId("provider-key-openai")).toBeInTheDocument();
      expect(rows()).toEqual(["provider-key-openai"]);
    });

    it("ignores a refused save that finishes after another project was chosen", async () => {
      const { state, control } = api({ role: "owner" });
      seedKey(state, "alpha-brand", "anthropic");
      show("owner");
      expect(await screen.findByTestId("provider-keys-none")).toBeInTheDocument();
      const release = hold(control, (c) => c.method === "POST");
      fireEvent.change(screen.getByTestId("provider-keys-secret"), { target: { value: "short" } });
      fireEvent.submit(screen.getByTestId("provider-keys-form"));
      fireEvent.change(select(), { target: { value: projectIdOf("alpha-brand") } });
      expect(await screen.findByTestId("provider-key-anthropic")).toBeInTheDocument();
      release();
      await waitFor(() => expect(select()).toBeEnabled());
      await settle();
      expect(screen.queryByTestId("provider-keys-action-error")).toBeNull();
      expect(rows()).toEqual(["provider-key-anthropic"]);
    });

    it("ignores a removal that finishes after another project was chosen", async () => {
      const { state, control, calls } = api({ role: "owner" });
      seedKey(state, "alpha-second", "openai");
      seedKey(state, "alpha-brand", "anthropic");
      show("owner");
      fireEvent.click(await screen.findByRole("button", { name: "Remove the OpenAI key" }));
      const release = hold(control, (c) => c.method === "DELETE");
      fireEvent.click(
        screen.getByRole("button", { name: "Confirm removal of the OpenAI key from the project alpha-second" }),
      );
      fireEvent.change(select(), { target: { value: projectIdOf("alpha-brand") } });
      expect(await screen.findByTestId("provider-key-anthropic")).toBeInTheDocument();

      release();
      await waitFor(() => expect(select()).toBeEnabled());
      await settle();
      expect(select()).toHaveValue(projectIdOf("alpha-brand"));
      expect(rows()).toEqual(["provider-key-anthropic"]);
      expect(screen.queryByTestId("provider-keys-saved")).toBeNull();
      expect(screen.queryByTestId("provider-keys-confirm-text")).toBeNull();
      expect(readsOf(calls, "alpha-second")).toBe(1);
      // Exactly the named key was removed, and the selected project's is intact.
      expect(calls.filter((c) => c.method === "DELETE").map((c) => c.path)).toEqual([
        `${keysOf("alpha-second")}?provider=openai`,
      ]);
      fireEvent.change(select(), { target: { value: projectIdOf("alpha-second") } });
      expect(await screen.findByTestId("provider-keys-none")).toBeInTheDocument();
      fireEvent.change(select(), { target: { value: projectIdOf("alpha-brand") } });
      expect(await screen.findByTestId("provider-key-anthropic")).toBeInTheDocument();
    });

    it("drops a removal that was not confirmed before another project was chosen", async () => {
      const { state, calls } = api({ role: "owner" });
      // Both projects hold a key for the same provider.
      seedKey(state, "alpha-second", "anthropic");
      seedKey(state, "alpha-brand", "anthropic");
      show("owner");
      fireEvent.click(await screen.findByRole("button", { name: "Remove the Anthropic key" }));
      expect(screen.getByTestId("provider-keys-confirm-text")).toHaveTextContent("the project alpha-second");
      fireEvent.change(select(), { target: { value: projectIdOf("alpha-brand") } });
      expect(await screen.findByTestId("provider-key-anthropic")).toBeInTheDocument();
      // Nothing is waiting to be confirmed on the other project's row.
      expect(screen.queryByTestId("provider-keys-confirm-text")).toBeNull();
      expect(buttons(/^Confirm removal/)).toEqual([]);
      // Asked again, the confirmation names the project now on screen, and acts on it.
      fireEvent.click(screen.getByRole("button", { name: "Remove the Anthropic key" }));
      expect(screen.getByTestId("provider-keys-confirm-text")).toHaveTextContent(
        "Remove the Anthropic key from the project alpha-brand?",
      );
      fireEvent.click(
        screen.getByRole("button", { name: "Confirm removal of the Anthropic key from the project alpha-brand" }),
      );
      expect(await screen.findByTestId("provider-keys-none")).toBeInTheDocument();
      expect(calls.filter((c) => c.method === "DELETE").map((c) => c.path)).toEqual([
        `${keysOf("alpha-brand")}?provider=anthropic`,
      ]);
    });

    it("names the organization when the key to remove is shared by all projects", async () => {
      const { state, calls } = api({ role: "admin" });
      seed(state, `/v1/projects/${projectUuidOf("alpha-second")}/providers/byo-key`, {
        provider: "mistral",
        api_key: SECRET,
        scope: "organization",
      });
      show("admin");
      fireEvent.click(await screen.findByRole("button", { name: "Remove the Mistral key" }));
      expect(screen.getByTestId("provider-keys-confirm-text")).toHaveTextContent(
        "Remove the Mistral key from all projects in this organization?",
      );
      fireEvent.click(
        screen.getByRole("button", {
          name: "Confirm removal of the Mistral key from all projects in this organization",
        }),
      );
      expect(await screen.findByTestId("provider-keys-none")).toBeInTheDocument();
      expect(calls.find((c) => c.method === "DELETE")?.path).toBe(
        `${keysOf("alpha-second")}?provider=mistral&scope=organization`,
      );
    });

    it("shows the newest project's keys when an older read answers last", async () => {
      const { state, control } = api({ role: "owner" });
      seedKey(state, "alpha-brand", "anthropic");
      seedKey(state, "alpha-second", "openai");
      show("owner");
      expect(await screen.findByTestId("provider-key-openai")).toBeInTheDocument();
      const release = hold(control, (c) => c.method === "GET" && c.path === keysOf("alpha-brand"));
      fireEvent.change(select(), { target: { value: projectIdOf("alpha-brand") } });
      fireEvent.change(select(), { target: { value: projectIdOf("alpha-second") } });
      expect(await screen.findByTestId("provider-key-openai")).toBeInTheDocument();
      release();
      await settle();
      expect(select()).toHaveValue(projectIdOf("alpha-second"));
      expect(rows()).toEqual(["provider-key-openai"]);
    });

    it("sends a key once when the form is submitted twice at the same moment", async () => {
      const { control, calls } = api({ role: "owner" });
      show("owner");
      fireEvent.change(await screen.findByTestId("provider-keys-secret"), { target: { value: SECRET } });
      const release = hold(control, (c) => c.method === "POST");
      const form = screen.getByTestId("provider-keys-form");
      // Both submits arrive before the screen has drawn again.
      act(() => {
        form.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
        form.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
      });
      fireEvent.submit(form);
      release();
      expect(await screen.findByTestId("provider-key-openai")).toBeInTheDocument();
      expect(calls.filter((c) => c.method === "POST")).toHaveLength(1);
    });

    it("sends a removal once when it is confirmed twice at the same moment", async () => {
      const { state, control, calls } = api({ role: "owner" });
      seedKey(state, "alpha-second", "openai");
      show("owner");
      fireEvent.click(await screen.findByRole("button", { name: "Remove the OpenAI key" }));
      const release = hold(control, (c) => c.method === "DELETE");
      const confirm = screen.getByRole("button", { name: /^Confirm removal of the OpenAI key/ });
      act(() => {
        confirm.click();
        confirm.click();
      });
      release();
      expect(await screen.findByTestId("provider-keys-none")).toBeInTheDocument();
      expect(calls.filter((c) => c.method === "DELETE")).toHaveLength(1);
    });

    it("does nothing with a save that finishes after the screen was left", async () => {
      const { control, calls } = api({ role: "owner" });
      const { unmount } = show("owner");
      expect(await screen.findByTestId("provider-keys-none")).toBeInTheDocument();
      const release = hold(control, (c) => c.method === "POST");
      await startSave();
      unmount();
      release();
      await settle();
      // No read follows the late answer.
      expect(readsOf(calls, "alpha-second")).toBe(1);
      expect(calls.filter((c) => c.method === "POST")).toHaveLength(1);
    });

    it("keeps a key typed for the next save while the first is still running", async () => {
      const { control, received } = api({ role: "owner" });
      show("owner");
      expect(await screen.findByTestId("provider-keys-none")).toBeInTheDocument();
      const release = hold(control, (c) => c.method === "POST");
      await startSave();
      // The sent key is already gone from the field.
      expect(screen.getByTestId("provider-keys-secret")).toHaveValue("");
      fireEvent.change(screen.getByTestId("provider-keys-secret"), { target: { value: NEXT_SECRET } });
      release();
      expect(await screen.findByTestId("provider-key-openai")).toHaveTextContent("••••wxyz");
      expect(screen.getByTestId("provider-keys-secret")).toHaveValue(NEXT_SECRET);
      expectSecretGone(received);
    });
  });

  it("shows a Viewer the metadata and no way to change it", async () => {
    const { state, calls, received } = api({ role: "viewer" });
    seedProviderKey(state);
    show("viewer");
    expect(await screen.findByTestId("provider-key-anthropic")).toHaveTextContent("••••wxyz");
    expect(screen.getByTestId("provider-keys-read-only").textContent).toBe(
      "You can see which keys are stored but not change them. An Owner, Admin or Operator can change a key of this project. Only an Owner or an Admin can change a key for all projects in this organization.",
    );
    expect(screen.queryByTestId("provider-keys-form")).toBeNull();
    expect(document.querySelector('input[type="password"]')).toBeNull();
    expect(buttons(/Rotate|Remove|Save|Replace/)).toEqual([]);
    expect(calls.every((c) => c.method === "GET")).toBe(true);
    expectSecretGone(received);
  });

  it("loads another project's keys when it is chosen", async () => {
    const { state } = api({ role: "owner" });
    seedProviderKey(state, "alpha-brand");
    show("owner");
    expect(await screen.findByTestId("provider-keys-none")).toBeInTheDocument();
    fireEvent.change(screen.getByTestId("provider-keys-project"), { target: { value: projectIdOf("alpha-brand") } });
    expect(await screen.findByTestId("provider-key-anthropic")).toBeInTheDocument();
  });

  it.each<[Plan]>([["agency"], ["enterprise"]])("offers the key form on the %s plan", async (plan) => {
    api({ role: "owner", plan });
    show("owner");
    expect(await screen.findByTestId("provider-keys-form")).toBeInTheDocument();
    expect(screen.queryByTestId("provider-keys-managed")).toBeNull();
  });

  it.each<[Plan, Role]>([
    ["free", "owner"],
    ["starter", "owner"],
    ["pro", "owner"],
    ["starter", "operator"],
    ["pro", "viewer"],
  ])("explains managed credits on the %s plan and offers a %s no key form", async (plan, role) => {
    const { calls, received } = api({ role, plan });
    show(role);
    const managed = await screen.findByTestId("provider-keys-managed");
    expect(managed).toHaveTextContent("This plan uses managed credits.");
    expect(managed).toHaveTextContent("Agency and Enterprise");
    expect(screen.queryByTestId("provider-keys-form")).toBeNull();
    expect(document.querySelector('input[type="password"]')).toBeNull();
    expect(buttons(/Save|Rotate|Remove|Replace/)).toEqual([]);
    expect(screen.queryByRole("alert")).toBeNull();
    expect(calls.every((c) => c.method === "GET")).toBe(true);
    // The API answers the list; with nothing stored the screen adds nothing.
    expect(received.at(-1)).toBe('{"keys":[],"usable_on_plan":false}');
    for (const extra of ["list", "none", "unused", "read-only", "error"]) {
      expect(screen.queryByTestId(`provider-keys-${extra}`), extra).toBeNull();
    }
  });

  // PM decision 8 (d): keys stored before a downgrade are listed and can be removed.
  describe("on a plan without own keys, with keys still stored", () => {
    const downgraded = (role: Role, plan: Plan) => {
      const mock = api({ role });
      seedProviderKey(mock.state);
      seed(mock.state, `/v1/projects/${projectUuidOf("alpha-second")}/providers/byo-key`, {
        provider: "mistral",
        api_key: SECRET,
        scope: "organization",
      });
      mock.state.plans.org_test_a = plan;
      return mock;
    };

    it.each<[Plan, Role, number]>([
      ["free", "owner", 2],
      ["starter", "owner", 2],
      ["pro", "owner", 2],
      ["pro", "admin", 2],
      ["starter", "operator", 1],
      ["free", "viewer", 0],
      ["pro", "viewer", 0],
    ])("on %s lists them for a %s, unused, with %i to remove", async (plan, role, removable) => {
      const { received, calls } = downgraded(role, plan);
      show(role);
      expect(await screen.findByTestId("provider-key-anthropic")).toHaveTextContent("••••wxyz");
      expect(screen.getByTestId("provider-key-mistral")).toHaveTextContent("all projects in this organization");
      expect(screen.getByTestId("provider-keys-managed")).toHaveTextContent("This plan uses managed credits.");
      const note = screen.getByTestId("provider-keys-unused");
      expect(note).toHaveTextContent("These keys are stored but not used on the current plan.");
      expect(screen.getByTestId("hosted-provider-keys").textContent).not.toMatch(PRICE);
      expect(buttons(/^Remove the/)).toHaveLength(removable);
      // Nothing that would store or rotate a key.
      expect(screen.queryByTestId("provider-keys-form")).toBeNull();
      expect(document.querySelector("input")).toBeNull();
      expect(buttons(/Rotate|Save|Replace|Add/)).toEqual([]);
      // Who can remove what, in words: the same rule as `removable` above.
      expect(screen.queryByTestId("provider-keys-read-only")?.textContent ?? null).toBe(
        role === "viewer"
          ? "You can see which keys are stored but not remove them. An Owner, Admin or Operator can remove a key of this project. Only an Owner or an Admin can remove a key for all projects in this organization."
          : null,
      );
      expect(calls.every((c) => c.method === "GET")).toBe(true);
      expectSecretGone(received);
    });

    it("removes each one after the usual confirmation, and then shows the plain explanation", async () => {
      const { calls, state } = downgraded("owner", "starter");
      show("owner");
      fireEvent.click(await screen.findByRole("button", { name: "Remove the Anthropic key" }));
      expect(screen.getByTestId("provider-keys-confirm-text")).toHaveTextContent(
        "Remove the Anthropic key from the project alpha-second?",
      );
      expect(calls.some((c) => c.method === "DELETE")).toBe(false);
      fireEvent.click(
        screen.getByRole("button", { name: "Confirm removal of the Anthropic key from the project alpha-second" }),
      );
      await waitFor(() => expect(screen.queryByTestId("provider-key-anthropic")).toBeNull());
      expect(screen.getByTestId("provider-key-mistral")).toBeInTheDocument();

      fireEvent.click(screen.getByRole("button", { name: "Remove the Mistral key" }));
      fireEvent.click(screen.getByRole("button", { name: /^Confirm removal of the Mistral key from all projects/ }));
      await waitFor(() => expect(screen.queryByTestId("provider-keys-list")).toBeNull());
      expect(screen.getByTestId("provider-keys-managed")).toBeInTheDocument();
      expect(screen.queryByTestId("provider-keys-unused")).toBeNull();
      expect(screen.queryByTestId("provider-keys-form")).toBeNull();
      expect(state.providerKeys).toEqual({ org_test_a: [] });
      expect(calls.filter((c) => c.method === "DELETE").map((c) => c.path)).toEqual([
        `${keysOf("alpha-second")}?provider=anthropic`,
        `${keysOf("alpha-second")}?provider=mistral&scope=organization`,
      ]);
    });
  });

  it("explains a write the API refuses for the plan, and keeps nothing", async () => {
    const { state, received } = api({ role: "owner", plan: "agency" });
    show("owner");
    fireEvent.change(await screen.findByTestId("provider-keys-secret"), { target: { value: SECRET } });
    // The plan changed after the screen loaded.
    state.plans.org_test_a = "pro";
    fireEvent.submit(screen.getByTestId("provider-keys-form"));
    const error = await screen.findByTestId("provider-keys-action-error");
    expect(error).toHaveAttribute("role", "alert");
    expect(error).toHaveTextContent("Agency and Enterprise");
    expect(error).toHaveTextContent("nothing was saved");
    expect(error).not.toHaveTextContent("byok_requires_agency_or_enterprise");
    expect(screen.getByTestId("provider-keys-secret")).toHaveValue("");
    expect(screen.queryByTestId("provider-keys-saved")).toBeNull();
    expect(JSON.stringify(state.providerKeys)).not.toContain("openai");
    expectSecretGone(received);
  });

  it("explains a key the API does not accept", async () => {
    api({ role: "operator" });
    show("operator");
    fireEvent.change(await screen.findByTestId("provider-keys-secret"), { target: { value: "short" } });
    fireEvent.submit(screen.getByTestId("provider-keys-form"));
    expect(await screen.findByTestId("provider-keys-action-error")).toHaveTextContent("8–4096 printable ASCII");
    expect(screen.getByTestId("provider-keys-secret")).toHaveValue("");
  });

  it("lets only a role with org.update remove an organization-wide key", async () => {
    const forRole = async (role: Role) => {
      const { state } = api({ role });
      seed(state, `/v1/projects/${projectUuidOf("alpha-second")}/providers/byo-key`, {
        provider: "mistral",
        api_key: SECRET,
        scope: "organization",
      });
      show(role);
      expect(await screen.findByTestId("provider-key-mistral")).toHaveTextContent("all projects in this organization");
      const offered = buttons(/Remove the Mistral key/).length;
      cleanup();
      return offered;
    };
    expect(await forRole("admin")).toBe(1);
    expect(await forRole("operator")).toBe(0);
  });

  it("tells a role that cannot list projects so", async () => {
    api({ role: "billing" });
    show("billing");
    expect(await screen.findByTestId("provider-keys-forbidden")).toBeInTheDocument();
    expect(screen.queryByTestId("provider-keys-form")).toBeNull();
  });

  it("says so when the keys cannot be loaded", async () => {
    const { control } = api({ role: "owner" });
    control.override = (call) => (call.path.includes("byo-key") ? { status: 503, body: { error: "vault_unavailable" } } : null);
    show("owner");
    expect(await screen.findByTestId("provider-keys-error")).toHaveTextContent("Keys could not be loaded");
    expect(screen.queryByTestId("provider-keys-form")).toBeNull();
  });
});

// ─────────────────────────── analytics model keys ───────────────────────────

describe("analytics model keys screen", () => {
  const show = (role: Role) => render(<HostedAnalyticsKeysSection access={accessFor(role)} />);
  const fill = (secret: string, model = "model-a") => {
    fireEvent.change(screen.getByTestId("analytics-keys-base-url"), { target: { value: "https://llm.example.test/v1" } });
    fireEvent.change(screen.getByTestId("analytics-keys-model"), { target: { value: model } });
    fireEvent.change(screen.getByTestId("analytics-keys-secret"), { target: { value: secret } });
  };

  it.each<[Role]>([["owner"], ["admin"]])("lets a %s set, rotate, switch to the default and remove", async (role) => {
    const { calls, received } = api({ role });
    show(role);
    expect(await screen.findByTestId("analytics-keys-none")).toBeInTheDocument();
    expect(screen.getByText("Managed default in use")).toBeInTheDocument();
    expect(screen.queryByTestId("analytics-keys-use-default")).toBeNull();

    // Set.
    expect(screen.getByTestId("analytics-keys-save")).toBeDisabled();
    fill(SECRET);
    fireEvent.submit(screen.getByTestId("analytics-keys-form"));
    const metadata = await screen.findByTestId("analytics-keys-metadata");
    expect(metadata).toHaveTextContent("https://llm.example.test/v1");
    expect(metadata).toHaveTextContent("model-a");
    expect(screen.getByTestId("analytics-keys-hint")).toHaveTextContent("••••wxyz");
    expect(screen.getByText("Your endpoint is in use")).toBeInTheDocument();
    expect(screen.getByTestId("analytics-keys-secret")).toHaveValue("");
    expect(JSON.parse(calls.find((c) => c.method === "POST")?.body ?? "{}")).toEqual({
      base_url: "https://llm.example.test/v1",
      model: "model-a",
      api_key: SECRET,
    });
    expectSecretGone(received);

    // Rotate: the endpoint and model are kept, the key is asked for again.
    expect(screen.getByTestId("analytics-keys-base-url")).toHaveValue("https://llm.example.test/v1");
    expect(screen.getByTestId("analytics-keys-save")).toBeDisabled();
    fill(NEXT_SECRET, "model-b");
    fireEvent.submit(screen.getByTestId("analytics-keys-form"));
    await waitFor(() => expect(screen.getByTestId("analytics-keys-hint")).toHaveTextContent("••••abcd"));
    expect(screen.getByTestId("analytics-keys-metadata")).toHaveTextContent("model-b");
    expectSecretGone(received, NEXT_SECRET);

    // Managed default.
    fireEvent.click(screen.getByTestId("analytics-keys-use-default"));
    expect(await screen.findByText("Managed default in use")).toBeInTheDocument();
    expect(calls.some((c) => c.path === "/api/analytics/byok/use-managed-default" && c.method === "POST")).toBe(true);
    expect(screen.queryByTestId("analytics-keys-use-default")).toBeNull();

    // Remove, after confirming.
    fireEvent.click(screen.getByTestId("analytics-keys-remove"));
    expect(calls.some((c) => c.method === "DELETE")).toBe(false);
    fireEvent.click(screen.getByTestId("analytics-keys-confirm-remove"));
    expect(await screen.findByTestId("analytics-keys-none")).toBeInTheDocument();
    expect(screen.queryByTestId("analytics-keys-metadata")).toBeNull();
  });

  it("shows stored metadata on load and never the key", async () => {
    const { state, received } = api({ role: "admin" });
    seedAnalytics(state);
    show("admin");
    expect(await screen.findByTestId("analytics-keys-hint")).toHaveTextContent("••••wxyz");
    expect(screen.getByTestId("analytics-keys-secret")).toHaveValue("");
    expectSecretGone(received);
  });

  // PM decision 8 (a): the metadata is for every role that lists keys; each
  // change also needs `org.update`.
  it.each<[Role]>([["operator"], ["viewer"]])("shows a %s the metadata read-only, with no notice of a refusal", async (role) => {
    const { state, calls, received } = api({ role });
    seedAnalytics(state);
    show(role);
    const metadata = await screen.findByTestId("analytics-keys-metadata");
    expect(metadata).toHaveTextContent("https://llm.example.test/v1");
    expect(metadata).toHaveTextContent("model-a");
    expect(screen.getByTestId("analytics-keys-hint")).toHaveTextContent("••••wxyz");
    expect(screen.getByText("Your endpoint is in use")).toBeInTheDocument();
    expect(screen.getByTestId("analytics-keys-read-only")).toHaveTextContent("An Owner or an Admin can.");
    expect(screen.queryByTestId("analytics-keys-forbidden")).toBeNull();
    expect(screen.queryByTestId("analytics-keys-error")).toBeNull();
    for (const control of ["form", "use-default", "remove", "confirm-remove", "save", "secret"]) {
      expect(screen.queryByTestId(`analytics-keys-${control}`), control).toBeNull();
    }
    expect(screen.queryAllByRole("button")).toEqual([]);
    expect(document.querySelector("input")).toBeNull();
    expect(calls.map((c) => `${c.method} ${c.path}`)).toEqual(["GET /api/analytics/byok"]);
    expectSecretGone(received);
  });

  it.each<[Role]>([["operator"], ["viewer"]])("tells a %s when nothing is configured, or the endpoint is not used", async (role) => {
    const { state } = api({ role });
    show(role);
    expect(await screen.findByTestId("analytics-keys-none")).toBeInTheDocument();
    expect(screen.getByTestId("analytics-keys-read-only")).toBeInTheDocument();
    expect(screen.queryAllByRole("button")).toEqual([]);
    cleanup();

    seedAnalytics(state);
    seed(state, "/v1/analytics/byok/use-managed-default", {});
    show(role);
    expect(await screen.findByText("The endpoint above is stored but not used.")).toBeInTheDocument();
    // Saving it again is not something this role can do.
    expect(screen.queryByText(/Save it again/)).toBeNull();
    expect(screen.queryAllByRole("button")).toEqual([]);
  });

  it("offers the changes only to roles with org.update", async () => {
    for (const role of ["owner", "admin"] as const) {
      const { state } = api({ role });
      seedAnalytics(state);
      show(role);
      expect(await screen.findByTestId("analytics-keys-use-default")).toBeInTheDocument();
      expect(screen.getByTestId("analytics-keys-form")).toBeInTheDocument();
      expect(screen.getByTestId("analytics-keys-remove")).toBeInTheDocument();
      expect(screen.queryByTestId("analytics-keys-read-only")).toBeNull();
      cleanup();
    }
  });

  // No menu entry leads a Billing member here. If the role changed while the
  // screen was open, the refusal is explained.
  it("explains a read the API refuses for the role", async () => {
    const { state } = api({ role: "billing" });
    seedAnalytics(state);
    show("billing");
    expect(await screen.findByTestId("analytics-keys-forbidden")).toHaveTextContent("Ask an Owner or an Admin");
    expect(screen.queryByTestId("analytics-keys-metadata")).toBeNull();
    expect(screen.queryAllByRole("button")).toEqual([]);
  });

  // The API refuses the read on these plans, so the screen cannot know whether
  // an endpoint is still stored: it must say the same, true thing in both cases.
  const ONLY_DEFAULT = "On this plan, analytics questions can use only the managed default model.";
  const EARLIER_ENDPOINT =
    "If an endpoint this organization set on an earlier plan is still stored, analytics questions are refused until an Owner or an Admin switches to the managed default.";
  const DEFAULT_HINT = "If questions are refused for this reason, switch to the managed default here.";

  describe("on a plan without own endpoints", () => {
    const open = async (role: Role, plan: Plan, stored: boolean) => {
      const mock = api({ role });
      if (stored) seedAnalytics(mock.state);
      mock.state.plans.org_test_a = plan;
      show(role);
      return { ...mock, managed: await screen.findByTestId("analytics-keys-managed") };
    };

    it.each<[Role, Plan, boolean]>([
      ["owner", "pro", true],
      ["admin", "starter", true],
      ["operator", "starter", true],
      ["viewer", "free", true],
      ["viewer", "pro", true],
      ["owner", "pro", false],
      ["operator", "free", false],
      ["viewer", "pro", false],
    ])("tells a %s on %s what happens to questions (endpoint stored: %s)", async (role, plan, stored) => {
      const { managed, calls, received } = await open(role, plan, stored);
      const changes = role === "owner" || role === "admin";
      expect(Array.from(managed.querySelectorAll("p"), (p) => p.textContent)).toEqual([
        ONLY_DEFAULT,
        "It is included in this plan, so there is no key to add here. Using your own model endpoint is available on the Agency and Enterprise plans.",
        EARLIER_ENDPOINT,
        ...(changes ? [DEFAULT_HINT] : []),
      ]);
      expect(screen.queryAllByRole("button").map((button) => button.textContent)).toEqual(
        changes ? ["Use the managed default"] : [],
      );
      expect(document.querySelector("input")).toBeNull();
      // The API did not say whether an endpoint is stored.
      expect(calls.map((c) => `${c.method} ${c.path}`)).toEqual(["GET /api/analytics/byok"]);
      expect(received.join("")).toContain("byok_requires_agency_or_enterprise");
      expectSecretGone(received);
    });

    it.each<[Role]>([["owner"], ["admin"]])("lets a %s switch a stored endpoint to the managed default", async (role) => {
      const { state, calls } = await open(role, "pro", true);
      expect(state.analytics).toMatchObject({ org_test_a: { use_managed_default: false } });
      fireEvent.click(screen.getByTestId("analytics-keys-use-default"));
      expect(await screen.findByTestId("analytics-keys-saved")).toHaveTextContent(
        "Analytics questions now use the managed default model.",
      );
      expect(state.analytics).toMatchObject({ org_test_a: { use_managed_default: true } });
      expect(screen.queryByTestId("analytics-keys-action-error")).toBeNull();
      expect(calls.filter((c) => c.method !== "GET").map((c) => `${c.method} ${c.path}`)).toEqual([
        "POST /api/analytics/byok/use-managed-default",
      ]);
    });
  });

  it.each<[Plan]>([["free"], ["starter"], ["pro"]])("explains the managed default on the %s plan, with no key form", async (plan) => {
    api({ role: "owner", plan });
    show("owner");
    const managed = await screen.findByTestId("analytics-keys-managed");
    expect(managed).toHaveTextContent(ONLY_DEFAULT);
    expect(screen.getByTestId("analytics-keys-earlier-endpoint").textContent).toBe(EARLIER_ENDPOINT);
    expect(managed).toHaveTextContent("Agency and Enterprise");
    expect(screen.queryByTestId("analytics-keys-form")).toBeNull();
    expect(document.querySelector('input[type="password"]')).toBeNull();
    // Not plan-gated by the API: a downgraded organization can switch back.
    fireEvent.click(screen.getByTestId("analytics-keys-use-default"));
    expect(await screen.findByTestId("analytics-keys-action-error")).toHaveTextContent(
      "No analytics model endpoint is configured",
    );
  });

  it("explains a write the API refuses for the plan, and keeps nothing", async () => {
    const { state, received } = api({ role: "owner" });
    show("owner");
    await screen.findByTestId("analytics-keys-form");
    fill(SECRET);
    state.plans.org_test_a = "starter";
    fireEvent.submit(screen.getByTestId("analytics-keys-form"));
    const error = await screen.findByTestId("analytics-keys-action-error");
    expect(error).toHaveTextContent("Agency and Enterprise");
    expect(error).toHaveTextContent("nothing was saved");
    expect(screen.getByTestId("analytics-keys-secret")).toHaveValue("");
    expect(JSON.stringify(state.analytics)).toBe("{}");
    expectSecretGone(received);
  });

  // Round 1 audit, the D1 class: one write at a time, and no result applied
  // over something the user changed in the meantime.
  describe("when a write is already running", () => {
    it("sends a key once when the form is submitted twice at the same moment", async () => {
      const { control, calls } = api({ role: "owner" });
      show("owner");
      await screen.findByTestId("analytics-keys-form");
      fill(SECRET);
      const release = hold(control, (c) => c.method === "POST");
      const form = screen.getByTestId("analytics-keys-form");
      act(() => {
        form.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
        form.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
      });
      fireEvent.submit(form);
      release();
      expect(await screen.findByTestId("analytics-keys-hint")).toHaveTextContent("••••wxyz");
      expect(calls.filter((c) => c.method === "POST")).toHaveLength(1);
    });

    it("locks the endpoint and model, and every other action, until the save is done", async () => {
      const { state, control, calls, received } = api({ role: "owner" });
      seedAnalytics(state);
      show("owner");
      await screen.findByTestId("analytics-keys-hint");
      fill(NEXT_SECRET, "model-b");
      const release = hold(control, (c) => c.method === "POST");
      fireEvent.submit(screen.getByTestId("analytics-keys-form"));
      expect(screen.getByTestId("analytics-keys-base-url")).toHaveAttribute("readonly");
      expect(screen.getByTestId("analytics-keys-model")).toHaveAttribute("readonly");
      for (const button of screen.getAllByRole("button")) expect(button).toBeDisabled();
      // The sent key is already gone from the field; one typed now is kept.
      expect(screen.getByTestId("analytics-keys-secret")).toHaveValue("");
      fireEvent.change(screen.getByTestId("analytics-keys-secret"), { target: { value: SECRET } });
      release();
      await waitFor(() => expect(screen.getByTestId("analytics-keys-hint")).toHaveTextContent("••••abcd"));
      expect(screen.getByTestId("analytics-keys-base-url")).not.toHaveAttribute("readonly");
      expect(screen.getByTestId("analytics-keys-model")).toHaveValue("model-b");
      expect(screen.getByTestId("analytics-keys-secret")).toHaveValue(SECRET);
      expect(calls.filter((c) => c.method !== "GET")).toHaveLength(1);
      expectSecretGone(received, NEXT_SECRET);
    });

    it("sends a removal once when it is confirmed twice at the same moment", async () => {
      const { state, control, calls } = api({ role: "owner" });
      seedAnalytics(state);
      show("owner");
      fireEvent.click(await screen.findByTestId("analytics-keys-remove"));
      const release = hold(control, (c) => c.method === "DELETE");
      const confirm = screen.getByTestId("analytics-keys-confirm-remove");
      act(() => {
        confirm.click();
        confirm.click();
        screen.getByTestId("analytics-keys-use-default").click();
      });
      release();
      expect(await screen.findByTestId("analytics-keys-none")).toBeInTheDocument();
      expect(calls.filter((c) => c.method !== "GET").map((c) => `${c.method} ${c.path}`)).toEqual([
        "DELETE /api/analytics/byok",
      ]);
    });

    it("switches to the managed default once when it is clicked twice at the same moment", async () => {
      const { state, control, calls } = api({ role: "owner" });
      seedAnalytics(state);
      show("owner");
      const button = await screen.findByTestId("analytics-keys-use-default");
      const release = hold(control, (c) => c.method === "POST");
      act(() => {
        button.click();
        button.click();
      });
      release();
      expect(await screen.findByText("Managed default in use")).toBeInTheDocument();
      expect(calls.filter((c) => c.method === "POST")).toHaveLength(1);
      // The stored endpoint is still shown: the switch changed only which one is used.
      expect(screen.getByTestId("analytics-keys-hint")).toHaveTextContent("••••wxyz");
    });
  });

  it("explains an endpoint the API does not accept", async () => {
    api({ role: "owner" });
    show("owner");
    await screen.findByTestId("analytics-keys-form");
    fireEvent.change(screen.getByTestId("analytics-keys-base-url"), { target: { value: "https://llm.example.test/api" } });
    fireEvent.change(screen.getByTestId("analytics-keys-model"), { target: { value: "model-a" } });
    fireEvent.change(screen.getByTestId("analytics-keys-secret"), { target: { value: SECRET } });
    fireEvent.submit(screen.getByTestId("analytics-keys-form"));
    expect(await screen.findByTestId("analytics-keys-action-error")).toHaveTextContent("https URL ending in /v1");
  });
});

// ─────────────────────────────── wording ───────────────────────────────

describe("wording", () => {
  it("explains every refusal the screens can meet without showing a bare code", () => {
    const result = (code: string, status = 403) => ({ ok: false, status, data: null, code, message: null });
    for (const code of [
      "byok_requires_agency_or_enterprise",
      "auth_forbidden",
      "cross_origin_forbidden",
      "api_key_not_accepted",
      "subscription_exists",
      "stripe_customer_not_found",
      "annual_checkout_disabled",
      "billing_not_configured",
      "vault_unavailable",
      "key_not_found",
      "byok_not_configured",
      "upstream_unavailable",
      "network_error",
    ]) {
      expect(explain(result(code)), code).not.toContain(code);
    }
    expect(explain(result("byok_requires_agency_or_enterprise"))).toMatch(/Agency and Enterprise.*managed credits/);
    expect(explain(result("internal_error", 500))).not.toContain("internal_error");
    expect(explain({ ok: false, status: 500, data: null, code: "internal_error", message: "pool timed out" })).not.toContain(
      "pool timed out",
    );
  });

  it("uses the product's names and no legacy ones", () => {
    // The retired names are assembled from fragments so that this file does
    // not itself contain them (repo-wide name checks scan test files too).
    const RETIRED_NAMES = new RegExp(
      [["agen", "tic"].join(""), ["open", "\\s?", "geo"].join(""), ["\\bo", "geo\\b"].join("")].join("|"),
      "i",
    );
    const files = [
      "app/settings/_components/hosted-billing.tsx",
      "app/settings/_components/hosted-provider-keys.tsx",
      "app/settings/_components/hosted-analytics-keys.tsx",
      "app/settings/_components/hosted-shared.tsx",
      "lib/settings/access.ts",
      "lib/settings/bff.ts",
      "lib/settings/client.ts",
    ];
    for (const file of files) {
      const source = readFileSync(file, "utf8");
      expect(source, file).not.toMatch(RETIRED_NAMES);
      expect(source, file).not.toMatch(PRICE);
    }
    expect(readFileSync(files[0], "utf8")).toContain("Citation Intelligence");
    expect(ROLES).toEqual(["owner", "admin", "billing", "operator", "viewer"]);
  });
});
