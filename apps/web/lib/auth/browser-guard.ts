// Hosted mode only: send the browser on when one of this app's API routes says
// the session or workspace can no longer serve the page (Story 66.2).
//
// Installed once over `window.fetch`, so every caller is covered, including
// direct `fetch` calls. It only observes: the original response is returned to
// the caller and no request is ever sent again.

const INSTALLED = Symbol.for("anseo.hosted-fetch-guard");

type Guarded = typeof fetch & { [INSTALLED]?: true };

/** Where this refusal sends the user, or `null` when it is not one of ours. */
async function destination(response: Response, returnTo: string): Promise<string | null> {
  if (response.status !== 401 && response.status !== 409) return null;
  let code: unknown;
  try {
    code = ((await response.clone().json()) as { error?: unknown }).error;
  } catch {
    return null;
  }
  const back = `returnTo=${encodeURIComponent(returnTo)}`;
  if (response.status === 409) {
    return code === "organization_selection_required" ? `/select-organization?${back}` : null;
  }
  // A page with a button, not an automatic sign-in, so this cannot loop.
  if (code === "unauthenticated") return `/sign-in-again?${back}`;
  return code === "no_workspace" ? "/no-workspace" : null;
}

/** Only this origin's authenticated API routes; share routes are excluded. */
function isGuarded(input: RequestInfo | URL): boolean {
  const raw = input instanceof Request ? input.url : String(input);
  const url = new URL(raw, window.location.href);
  return (
    url.origin === window.location.origin &&
    url.pathname.startsWith("/api/") &&
    !url.pathname.startsWith("/api/shared/")
  );
}

/** Safe to call repeatedly. Returns a function that removes the wrapper. */
export function installHostedFetchGuard(
  navigate: (path: string) => void = (path) => window.location.assign(path),
): () => void {
  const original = window.fetch as Guarded;
  if (original[INSTALLED]) return () => {};
  // Several requests usually fail together; one navigation is enough.
  let leaving = false;

  const guarded: Guarded = async (input, init) => {
    const response = await original.call(window, input, init);
    const { pathname, search } = window.location;
    // A share page must behave the same for every visitor.
    if (leaving || pathname.startsWith("/shared/") || !isGuarded(input)) return response;
    const target = await destination(response, `${pathname}${search}`);
    if (target && !leaving && target.split("?")[0] !== pathname) {
      leaving = true;
      navigate(target);
    }
    return response;
  };
  guarded[INSTALLED] = true;
  window.fetch = guarded;

  return () => {
    if (window.fetch === guarded) window.fetch = original;
  };
}
