// Authentication mode and startup configuration (Story 66.2).
//
// Self-host is the default only when `ANSEO_WEB_AUTH_MODE` is unset AND nothing
// WorkOS-related is configured. Hosted mode is opted into explicitly and never
// falls back to the shared API key.
//
// Pure, with no dependency beyond the import-free `body-limit`: imported by the
// proxy, instrumentation, server code and (harmlessly) client bundles, where the
// environment is empty.

import { isWorkosMode } from "./body-limit";

export type AuthMode = "selfhost" | "workos";

type Env = Record<string, string | undefined>;

export class AuthConfigError extends Error {
  constructor(message: string) {
    super(message);
    this.name = "AuthConfigError";
  }
}

const present = (value: string | undefined): boolean => Boolean(value?.trim());

const isWorkOsName = (name: string): boolean =>
  name.startsWith("WORKOS_") || name.startsWith("NEXT_PUBLIC_WORKOS_");

export function getAuthMode(env: Env = process.env): AuthMode {
  if (isWorkosMode(env.ANSEO_WEB_AUTH_MODE)) return "workos";
  if (present(env.ANSEO_WEB_AUTH_MODE)) {
    throw new AuthConfigError(
      "ANSEO_WEB_AUTH_MODE has an unknown value. Use `workos`, or leave it unset for self-host.",
    );
  }
  const configured = Object.keys(env).filter((name) => isWorkOsName(name) && present(env[name]));
  if (configured.length > 0) {
    throw new AuthConfigError(
      `WorkOS settings are present (${configured.sort().join(", ")}) but ANSEO_WEB_AUTH_MODE is unset. ` +
        "Set ANSEO_WEB_AUTH_MODE=workos, or remove them.",
    );
  }
  return "selfhost";
}

export const isHostedMode = (): boolean => getAuthMode() === "workos";

/** The shared project key. Hosted mode never reads or sends it. */
export function sharedApiKey(): string | undefined {
  return isHostedMode() ? undefined : process.env.ANSEO_API_KEY || undefined;
}

const LOOPBACK_HOSTS = new Set(["localhost", "127.0.0.1", "[::1]", "::1"]);

const REQUIRED = [
  "WORKOS_CLIENT_ID",
  "WORKOS_API_KEY",
  "WORKOS_COOKIE_PASSWORD",
  "NEXT_PUBLIC_WORKOS_REDIRECT_URI",
  "TURNSTILE_SECRET_KEY",
  "NEXT_PUBLIC_TURNSTILE_SITE_KEY",
] as const;

function parseUrl(name: string, value: string): URL {
  try {
    return new URL(value);
  } catch {
    throw new AuthConfigError(`${name} is not a valid URL.`);
  }
}

/**
 * The WorkOS SDK and the Siteverify client accept endpoint overrides so tests
 * can point at local mocks. A production server refuses anything that would
 * move verification away from the real services.
 */
function checkOverrides(env: Env, production: boolean): void {
  const host = env.WORKOS_API_HOSTNAME?.trim();
  const https = env.WORKOS_API_HTTPS?.trim();
  const port = env.WORKOS_API_PORT?.trim();
  if (production) {
    if (
      (host && host !== "api.workos.com") ||
      (https && https !== "true") ||
      (port && port !== "443")
    ) {
      throw new AuthConfigError("WorkOS API overrides are for tests and are refused in production.");
    }
    if (present(env.TURNSTILE_SITEVERIFY_URL)) {
      throw new AuthConfigError("TURNSTILE_SITEVERIFY_URL is for tests and is refused in production.");
    }
    return;
  }
  if (host && host !== "api.workos.com" && !LOOPBACK_HOSTS.has(host)) {
    throw new AuthConfigError("WORKOS_API_HOSTNAME may only be overridden with a loopback host.");
  }
  if (https === "false" && !(host && LOOPBACK_HOSTS.has(host))) {
    throw new AuthConfigError("WORKOS_API_HTTPS=false is only allowed with a loopback host.");
  }
  const siteverify = env.TURNSTILE_SITEVERIFY_URL?.trim();
  if (siteverify && !LOOPBACK_HOSTS.has(parseUrl("TURNSTILE_SITEVERIFY_URL", siteverify).hostname)) {
    throw new AuthConfigError("TURNSTILE_SITEVERIFY_URL may only point at a loopback host.");
  }
}

/**
 * Self-serve workspace provisioning switch (Story 66.6).
 * Off whenever unset, in every environment. Unknown values fail at boot.
 * Values match the API exactly (case-sensitive).
 */
export function isSelfServeProvisioningEnabled(env: Env = process.env): boolean {
  const raw = env.ANSEO_SELF_SERVE_PROVISIONING?.trim() ?? "";
  if (raw === "" || raw === "off" || raw === "false" || raw === "0") return false;
  if (raw === "on" || raw === "true" || raw === "1") return true;
  throw new AuthConfigError(
    "ANSEO_SELF_SERVE_PROVISIONING has an unknown value. Use on or off, or leave it unset.",
  );
}

/** Throws unless the configuration is safe to serve. Never quotes a secret. */
export function validateAuthConfig(env: Env = process.env): AuthMode {
  const mode = getAuthMode(env);
  isSelfServeProvisioningEnabled(env);
  if (mode === "selfhost") return mode;

  const missing = REQUIRED.filter((name) => !present(env[name]));
  if (missing.length > 0) {
    throw new AuthConfigError(`Hosted mode is missing ${missing.join(", ")}.`);
  }
  if ((env.WORKOS_COOKIE_PASSWORD ?? "").length < 32) {
    throw new AuthConfigError("WORKOS_COOKIE_PASSWORD must be at least 32 characters.");
  }
  const redirect = parseUrl("NEXT_PUBLIC_WORKOS_REDIRECT_URI", env.NEXT_PUBLIC_WORKOS_REDIRECT_URI ?? "");
  const local = redirect.protocol === "http:" && LOOPBACK_HOSTS.has(redirect.hostname);
  if (redirect.protocol !== "https:" && !local) {
    throw new AuthConfigError("NEXT_PUBLIC_WORKOS_REDIRECT_URI must use https outside local development.");
  }
  if (redirect.pathname !== "/callback") {
    throw new AuthConfigError("NEXT_PUBLIC_WORKOS_REDIRECT_URI must point at /callback.");
  }
  const sameSite = env.WORKOS_COOKIE_SAMESITE?.trim().toLowerCase();
  if (sameSite && sameSite !== "lax") {
    throw new AuthConfigError("WORKOS_COOKIE_SAMESITE must be lax or unset.");
  }
  checkOverrides(env, env.NODE_ENV === "production");
  return mode;
}

/**
 * The browser-facing origin, taken from the registered redirect URI. No request
 * header contributes to it. Throws when it is not configured.
 */
export function appOrigin(): string {
  const url = new URL(process.env.NEXT_PUBLIC_WORKOS_REDIRECT_URI ?? "");
  if (url.protocol !== "https:" && url.protocol !== "http:") {
    throw new AuthConfigError("NEXT_PUBLIC_WORKOS_REDIRECT_URI must be an http(s) URL.");
  }
  return url.origin;
}
