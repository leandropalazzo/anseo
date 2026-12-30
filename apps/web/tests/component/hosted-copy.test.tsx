// Story 66.2: hosted customers see nothing that is only true of a local
// deployment, and nothing pointing at controls the dashboard does not have.

import { fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { StepBrand } from "@/app/(onboarding)/_components/step-brand";
import { StepConnectProviders } from "@/app/(onboarding)/_components/step-connect-providers";
import { StepFirstRun } from "@/app/(onboarding)/_components/step-first-run";
import { StepScheduleAlerts } from "@/app/(onboarding)/_components/step-schedule-alerts";
import OnboardingPage from "@/app/(onboarding)/onboarding/page";
import PromptsPage from "@/app/prompts/page";
import { BrandSection } from "@/app/settings/_components/brand";
import SettingsPage from "@/app/settings/page";
import { HostedProvider } from "@/components/auth/hosted-context";

vi.mock("next/navigation", () => ({
  usePathname: () => "/",
  useRouter: () => ({ push: vi.fn(), refresh: vi.fn(), replace: vi.fn() }),
  useSearchParams: () => new URLSearchParams(),
}));

const BRAND = {
  project_id: "p1",
  name: "Acme",
  variants: [],
  competitors: [],
  site_url: null,
};

const realFetch = window.fetch;

beforeEach(() => {
  window.localStorage.clear();
  window.fetch = vi.fn<typeof fetch>(async (input, init) => {
    const url = String(input);
    if (url.includes("/setup/status")) return Response.json({ api_keys: [] });
    if (url.includes("/setup/brand")) {
      return init?.method === "PUT"
        ? Response.json({ ...BRAND, name: "Renamed", restart_required: true })
        : Response.json(BRAND);
    }
    if (url.includes("/projects")) return Response.json({ projects: [] });
    return Response.json([]);
  });
});
afterEach(() => {
  window.fetch = realFetch;
});

const show = (hosted: boolean, node: React.ReactNode) =>
  render(<HostedProvider hosted={hosted}>{node}</HostedProvider>);

const NOT_CONFIGURED = "No provider is configured for this workspace yet.";

describe("provider hints", () => {
  it.each([
    ["prompts", <PromptsPage key="p" />, /Configure a provider key in Settings/],
    ["brand settings", <BrandSection key="b" />, /Configure a provider key to enable/],
    ["onboarding brand", <StepBrand key="s" onNext={() => {}} />, /Add a provider key/],
  ])("%s names no key control when hosted", async (_, node, selfHostText) => {
    show(true, node);
    expect(await screen.findByText(NOT_CONFIGURED)).toBeInTheDocument();
    expect(screen.queryByText(selfHostText)).toBeNull();
  });

  it.each([
    ["prompts", <PromptsPage key="p" />, /Configure a provider key in Settings/],
    ["brand settings", <BrandSection key="b" />, /Configure a provider key to enable/],
    ["onboarding brand", <StepBrand key="s" onNext={() => {}} />, /Add a provider key/],
  ])("%s keeps its text in self-host", async (_, node, selfHostText) => {
    show(false, node);
    expect(await screen.findByText(selfHostText)).toBeInTheDocument();
  });
});

describe("renaming the brand", () => {
  const rename = async (hosted: boolean) => {
    show(hosted, <BrandSection />);
    fireEvent.change(await screen.findByTestId("brand-name-input"), {
      target: { value: "Renamed" },
    });
    return screen.getByTestId("brand-rename-warning");
  };

  it("mentions no restart when hosted and tells the project switcher", async () => {
    const changed = vi.fn();
    window.addEventListener("anseo:projects-changed", changed);
    expect(await rename(true)).not.toHaveTextContent(/restart/i);
    fireEvent.click(screen.getByTestId("brand-save"));
    expect(await screen.findByTestId("brand-saved")).toBeInTheDocument();
    expect(screen.queryByTestId("brand-restart-required")).toBeNull();
    expect(changed).toHaveBeenCalled();
    window.removeEventListener("anseo:projects-changed", changed);
  });

  it("still asks for a restart in self-host", async () => {
    expect(await rename(false)).toHaveTextContent("the API must be restarted");
    fireEvent.click(screen.getByTestId("brand-save"));
    expect(await screen.findByTestId("brand-restart-required")).toBeInTheDocument();
  });
});

describe("settings and onboarding", () => {
  const sections = () =>
    screen
      .getAllByTestId(/^settings-section-/)
      .map((node) => node.dataset.testid?.replace("settings-section-", ""));

  it("offers only the sections that apply when hosted", () => {
    show(true, <SettingsPage />);
    expect(sections()).toEqual(["projects", "providers", "brand"]);
    expect(screen.getByText(/four-step setup/)).toBeInTheDocument();
  });

  it("keeps every section in self-host", () => {
    show(false, <SettingsPage />);
    expect(sections()).toHaveLength(8);
  });

  it("skips the deployment choice when hosted", () => {
    show(true, <OnboardingPage />);
    expect(screen.queryByTestId("step-nav-init")).toBeNull();
    expect(screen.queryByText("Choose your deployment")).toBeNull();
    expect(screen.queryByText(/ogeo init/)).toBeNull();
    expect(screen.getByText("Connect provider access")).toBeInTheDocument();
  });

  it("starts with it in self-host", () => {
    show(false, <OnboardingPage />);
    expect(screen.getByText("Choose your deployment")).toBeInTheDocument();
  });
});

describe("hosted onboarding steps", () => {
  it("numbers the four hosted steps from 1", async () => {
    show(true, <StepConnectProviders onNext={() => {}} />);
    expect(await screen.findByText("step 1 · access")).toBeInTheDocument();
    show(true, <StepBrand onNext={() => {}} />);
    expect(await screen.findByText("step 2 · brand & competitors")).toBeInTheDocument();
    show(true, <StepFirstRun onNext={() => {}} />);
    expect(await screen.findByText("step 3 · first prompt run")).toBeInTheDocument();
    show(true, <StepScheduleAlerts onComplete={() => {}} />);
    expect(await screen.findByText("step 4 · schedule & alerts")).toBeInTheDocument();
  });

  it("keeps the self-host step numbers", async () => {
    show(false, <StepConnectProviders onNext={() => {}} />);
    expect(await screen.findByText("step 2 · access")).toBeInTheDocument();
    show(false, <StepScheduleAlerts onComplete={() => {}} />);
    expect(await screen.findByText("step 5 · schedule & alerts")).toBeInTheDocument();
  });

  it("does not play the sample run log when hosted", async () => {
    const next = vi.fn();
    show(true, <StepFirstRun onNext={next} />);
    expect(await screen.findByTestId("first-run-hosted-note")).toBeInTheDocument();
    expect(screen.queryByTestId("first-run-log")).toBeNull();
    expect(screen.queryByText(/persisted 4 runs/)).toBeNull();
    expect(screen.queryByRole("button", { name: "Run" })).toBeNull();
    const cont = screen.getByRole("button", { name: "Continue" });
    expect(cont).toBeEnabled();
    fireEvent.click(cont);
    expect(next).toHaveBeenCalledTimes(1);
  });

  it("keeps the self-host first-run log", () => {
    show(false, <StepFirstRun onNext={() => {}} />);
    expect(screen.getByTestId("first-run-log")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Run" })).toBeInTheDocument();
  });
});
