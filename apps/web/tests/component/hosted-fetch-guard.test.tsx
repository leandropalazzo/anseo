// Story 66.2: the browser leaves a page its session or workspace can no longer
// serve, whichever component made the call. Self-host and share pages do not.

import { render } from "@testing-library/react";
import { useEffect } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { HostedProvider } from "@/components/auth/hosted-context";
import { installHostedFetchGuard } from "@/lib/auth/browser-guard";

const refusal = (status: number, error: string) => () =>
  Promise.resolve(Response.json({ error }, { status }));

const realFetch = window.fetch;
let remove: (() => void) | undefined;

function install(respond: () => Promise<Response>) {
  const upstream = vi.fn<typeof fetch>(respond);
  window.fetch = upstream;
  const navigate = vi.fn();
  remove = installHostedFetchGuard(navigate);
  return { upstream, navigate };
}

beforeEach(() => window.history.replaceState(null, "", "/runs?tab=failed"));
afterEach(() => {
  remove?.();
  remove = undefined;
  window.fetch = realFetch;
});

const BACK = "returnTo=%2Fruns%3Ftab%3Dfailed";

describe("refusals from this app's API routes", () => {
  it.each([
    [401, "unauthenticated", `/sign-in-again?${BACK}`],
    [401, "no_workspace", "/no-workspace"],
    [409, "organization_selection_required", `/select-organization?${BACK}`],
  ])("%i %s navigates to %s", async (status, code, target) => {
    const { navigate } = install(refusal(status, code));
    const response = await fetch("/api/projects");
    expect(navigate).toHaveBeenCalledExactlyOnceWith(target);
    // The caller still gets the answer, body unread.
    expect(response.status).toBe(status);
    expect(await response.json()).toEqual({ error: code });
  });

  it("navigates once and never sends a mutation again", async () => {
    const { upstream, navigate } = install(refusal(401, "unauthenticated"));
    await Promise.all([
      fetch("/api/projects", { method: "POST", body: "{}" }),
      fetch(new Request(`${window.location.origin}/api/dashboards`, { method: "DELETE" })),
      fetch(new URL("/api/schedules", window.location.origin)),
    ]);
    expect(upstream).toHaveBeenCalledTimes(3);
    expect(navigate).toHaveBeenCalledTimes(1);
  });

  it.each([
    [401, "auth_invalid"],
    [403, "unauthenticated"],
    [409, "rename_blocked_has_runs"],
    [500, "no_workspace"],
  ])("leaves %i %s to the caller", async (status, code) => {
    const { navigate } = install(refusal(status, code));
    await fetch("/api/projects");
    expect(navigate).not.toHaveBeenCalled();
  });

  it("does not navigate to the page already shown", async () => {
    window.history.replaceState(null, "", "/no-workspace");
    const { navigate } = install(refusal(401, "no_workspace"));
    await fetch("/api/projects");
    expect(navigate).not.toHaveBeenCalled();
  });

  it.each(["/api/shared/dashboards/t", "https://elsewhere.example/api/projects", "/v1/projects"])(
    "ignores %s",
    async (url) => {
      const { navigate } = install(refusal(401, "unauthenticated"));
      await fetch(url);
      expect(navigate).not.toHaveBeenCalled();
    },
  );

  it("does nothing on a public share page", async () => {
    window.history.replaceState(null, "", "/shared/dashboards/t");
    const { navigate } = install(refusal(401, "unauthenticated"));
    await fetch("/api/projects");
    expect(navigate).not.toHaveBeenCalled();
  });
});

describe("installation", () => {
  const seenByChild = (hosted: boolean) => {
    let seen: typeof fetch | undefined;
    function Child() {
      useEffect(() => {
        seen = window.fetch;
      }, []);
      return null;
    }
    render(
      <HostedProvider hosted={hosted}>
        <Child />
      </HostedProvider>,
    );
    return seen;
  };

  it("is in place before a child's first effect when hosted", () => {
    const upstream = vi.fn<typeof fetch>();
    window.fetch = upstream;
    const seen = seenByChild(true);
    expect(seen).not.toBe(upstream);
    // A second provider render does not wrap the wrapper.
    expect(seenByChild(true)).toBe(seen);
  });

  it("leaves fetch untouched in self-host", () => {
    const upstream = vi.fn<typeof fetch>();
    window.fetch = upstream;
    expect(seenByChild(false)).toBe(upstream);
  });
});
