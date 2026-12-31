// Which paths are public, which return targets are safe, and which screens have
// no hosted equivalent (Story 66.2). Page protection is deny-by-default: a path
// is protected unless it is listed here.

export const AUTH_ROUTES: readonly string[] = [
  "/login",
  "/signup",
  "/signup/verify",
  "/callback",
  "/logout",
  "/invite",
  "/no-workspace",
  "/sign-in-again",
];

/** Files served from `public/` and the app-router metadata assets. */
export const PUBLIC_FILES: readonly string[] = [
  "/anseo-lockup-dark.svg",
  "/anseo-lockup-light.svg",
  "/anseo-mark-mono.svg",
  "/anseo-mark.svg",
  "/icon-192.png",
  "/icon-512-maskable.png",
  "/icon-512.png",
  "/favicon.ico",
  "/icon.svg",
  "/icon.png",
  "/apple-icon.png",
  "/opengraph-image.png",
  "/twitter-image.png",
  "/manifest.webmanifest",
];

export const HEALTH_PATH = "/api/health";

/** Token-authorised: never read, set or refresh a session here. */
export function isSharePath(pathname: string): boolean {
  return pathname.startsWith("/shared/") || pathname.startsWith("/api/shared/");
}

export function isStaticPath(pathname: string): boolean {
  return (
    pathname.startsWith("/_next/static/") ||
    pathname === "/_next/image" ||
    PUBLIC_FILES.includes(pathname)
  );
}

export function isPublicPath(pathname: string): boolean {
  return (
    AUTH_ROUTES.includes(pathname) ||
    pathname === HEALTH_PATH ||
    isSharePath(pathname) ||
    isStaticPath(pathname)
  );
}

const DEFAULT_LANDING = "/";
const PLACEHOLDER = "http://return.invalid";

/**
 * A relative same-origin page path, or `/`. Refuses anything that a browser or
 * a proxy could read as another origin, including encoded separators.
 */
export function safeReturnPath(raw: string | null | undefined): string {
  if (!raw || !raw.startsWith("/") || raw.startsWith("//")) return DEFAULT_LANDING;
  // Backslashes are read as slashes by browsers; control characters are stripped.
  if (/[\\\u0000-\u001f\u007f]/.test(raw)) return DEFAULT_LANDING;
  let url: URL;
  let decoded: string;
  try {
    url = new URL(raw, PLACEHOLDER);
    decoded = decodeURIComponent(url.pathname);
  } catch {
    return DEFAULT_LANDING;
  }
  if (url.origin !== PLACEHOLDER) return DEFAULT_LANDING;
  if (url.pathname.startsWith("//") || decoded.startsWith("//") || decoded.includes("\\")) {
    return DEFAULT_LANDING;
  }
  if (AUTH_ROUTES.includes(url.pathname) || url.pathname.startsWith("/api/")) {
    return DEFAULT_LANDING;
  }
  // Next.js's own cache-busting parameter is not part of the page asked for.
  url.searchParams.delete("_rsc");
  return `${url.pathname}${url.search}`;
}

/**
 * Screens whose API routes are self-host-only, closed to access tokens or
 * operator-only when hosted (Story 70.3). `/mcp` itself stays; only the
 * per-tool call log pages go.
 */
export function isHostedUnavailable(pathname: string): boolean {
  return (
    ["/analytics", "/setup", "/marketplace", "/hallucination", "/dev"].some(
      (root) => pathname === root || pathname.startsWith(`${root}/`),
    ) || pathname.startsWith("/mcp/")
  );
}
