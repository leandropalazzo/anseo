import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { GET } from "@/app/api/shared/dashboards/[token]/route";
import { SharedDashboard } from "@/components/dashboards/shared-dashboard";
import { addWidget, getDashboardData } from "@/lib/api/dashboards";
import type { Compare, NewWidgetRequest } from "@/lib/dashboards/types";

afterEach(() => {
  cleanup();
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

const json = (status: number, body: unknown, headers: Record<string, string> = {}) =>
  new Response(JSON.stringify(body), { status, headers });

const BOARD = {
  name: "Shared board",
  description: null,
  global_filters: {},
  compare: { requested: "previous_period", applied: "previous_period" },
  widgets: [],
};

describe("shared dashboard proxy", () => {
  it.each([200, 404, 429])("forwards %i and Retry-After without caching", async (status) => {
    const upstream = vi.fn(async () =>
      json(status, status === 200 ? BOARD : { error: "x", message: "x" }, {
        "Retry-After": "42",
        "Cache-Control": "public, max-age=600",
      }),
    );
    vi.stubGlobal("fetch", upstream);
    const response = await GET(new Request("http://localhost:3000/api/shared/dashboards/tok"), {
      params: Promise.resolve({ token: "tok" }),
    });
    expect(response.status).toBe(status);
    expect(response.headers.get("Retry-After")).toBe("42");
    expect(response.headers.get("Cache-Control")).toBe("private, no-store, max-age=0");
    const [url, init] = upstream.mock.calls[0] as unknown as [string, RequestInit];
    expect(url).toMatch(/\/v1\/shared\/dashboards\/tok$/);
    expect(init.cache).toBe("no-store");
    expect(init.headers).toEqual({});
  });
});

describe("rate-limited shared dashboard", () => {
  it("explains the wait and allows a manual retry afterwards", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    const fetchMock = vi
      .fn()
      .mockResolvedValueOnce(json(429, { error: "rate_limited", message: "slow" }, { "Retry-After": "30" }))
      .mockResolvedValueOnce(json(200, BOARD));
    vi.stubGlobal("fetch", fetchMock);
    render(<SharedDashboard token="tok" />);
    const notice = await screen.findByTestId("shared-rate-limited");
    expect(notice).toHaveTextContent("You can try again in about 30 seconds.");
    expect(screen.queryByRole("alert")).toBeNull();
    expect(screen.queryByText("Loading dashboard…")).toBeNull();
    const retry = screen.getByRole("button", { name: "Try again" });
    expect(retry).toBeDisabled();
    await act(async () => {
      await vi.advanceTimersByTimeAsync(30_000);
    });
    expect(fetchMock).toHaveBeenCalledTimes(1);
    expect(retry).toBeEnabled();
    fireEvent.click(retry);
    expect(await screen.findByRole("heading", { level: 1, name: "Shared board" })).toBeInTheDocument();
  });

  it("reads an HTTP-date Retry-After", async () => {
    const at = new Date(Date.now() + 10 * 60_000).toUTCString();
    vi.stubGlobal("fetch", async () => json(429, { error: "rate_limited" }, { "Retry-After": at }));
    render(<SharedDashboard token="tok" />);
    expect(await screen.findByTestId("shared-rate-limited")).toHaveTextContent("about 10 minutes");
  });

  it("offers a retry when no wait is given", async () => {
    vi.stubGlobal("fetch", async () => json(429, { error: "rate_limited" }));
    render(<SharedDashboard token="tok" />);
    expect(await screen.findByTestId("shared-rate-limited")).toHaveTextContent("Please try again a little later.");
    expect(screen.getByRole("button", { name: "Try again" })).toBeEnabled();
  });
});

describe("dashboard client requests", () => {
  it("sends only supported comparisons in a session override", async () => {
    const paths: string[] = [];
    vi.stubGlobal("fetch", async (path: string) => {
      paths.push(path);
      return json(200, {});
    });
    await getDashboardData("d1", { compare: "previous_period" });
    await getDashboardData("d1", { compare: "previous_year" as unknown as Compare });
    expect(paths).toEqual([
      "/api/dashboards/d1/data?override=true&compare=previous_period",
      "/api/dashboards/d1/data?override=true&compare=none",
    ]);
  });

  it("never stores recipe results with a new widget", async () => {
    let body: unknown;
    vi.stubGlobal("fetch", async (_: string, init: RequestInit) => {
      body = JSON.parse(String(init.body));
      return json(201, {});
    });
    const binding: NewWidgetRequest = {
      recipe_id: "r",
      recipe_version: 1,
      widget_type: "kpi",
      params: { window_days: 7 },
    };
    await addWidget("d1", { ...binding, options: { series: [1, 2] }, widget: {} } as NewWidgetRequest);
    expect(body).toEqual(binding);
  });
});
