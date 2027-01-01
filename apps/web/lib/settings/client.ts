// Browser-side helpers for the hosted settings screens (Story 66.7). Requests
// go to this app's own routes; the browser holds no credential.

export interface ApiResult<T> {
  ok: boolean;
  /** `0` when the request never got an answer. */
  status: number;
  data: T | null;
  /** The API's error code, when it sent one. */
  code: string | null;
  message: string | null;
}

export async function settingsFetch<T>(
  path: string,
  init: { method?: string; body?: unknown } = {},
): Promise<ApiResult<T>> {
  let response: Response;
  try {
    response = await fetch(path, {
      method: init.method ?? "GET",
      cache: "no-store",
      ...(init.body === undefined
        ? {}
        : { headers: { "Content-Type": "application/json" }, body: JSON.stringify(init.body) }),
    });
  } catch {
    return { ok: false, status: 0, data: null, code: "network_error", message: null };
  }
  let parsed: unknown = null;
  try {
    const text = await response.text();
    parsed = text ? JSON.parse(text) : null;
  } catch {
    parsed = null;
  }
  if (response.ok) {
    return { ok: true, status: response.status, data: parsed as T | null, code: null, message: null };
  }
  const body = (parsed && typeof parsed === "object" ? parsed : {}) as { error?: unknown; message?: unknown };
  return {
    ok: false,
    status: response.status,
    data: null,
    code: typeof body.error === "string" ? body.error : null,
    message: typeof body.message === "string" ? body.message : null,
  };
}

export const BYOK_PLAN_CODE = "byok_requires_agency_or_enterprise";

/** The API refused because of the caller's role. */
export const isRoleRefusal = (result: ApiResult<unknown>): boolean =>
  result.status === 403 && (result.code === "auth_forbidden" || result.code === "forbidden");

const EXPLANATIONS: Readonly<Record<string, string>> = {
  [BYOK_PLAN_CODE]:
    "Your own keys are available on the Agency and Enterprise plans. This workspace's plan uses managed credits, so nothing was saved.",
  auth_forbidden: "Your role does not allow this. Nothing was changed.",
  forbidden: "Your role does not allow this. Nothing was changed.",
  api_key_not_accepted: "This needs a signed-in user. API keys are not accepted here.",
  cross_origin_forbidden: "The request was refused because it did not come from this site. Reload the page and try again.",
  unauthenticated: "Your session has ended. Sign in again.",
  project_unavailable: "The selected project is no longer available. Reload the page and try again.",
  project_not_found: "That project was not found in this organization.",
  key_not_found: "No key is stored for that provider.",
  byok_not_configured: "No analytics model endpoint is configured.",
  vault_unavailable: "Key storage is not available right now, so nothing was saved. Try again later.",
  subscription_exists: "This organization already has a subscription. Use Manage billing to change the plan.",
  stripe_customer_not_found: "There is no billing account yet. Complete a checkout first.",
  annual_checkout_disabled: "Annual billing is not available at the moment. Choose monthly billing.",
  plan_not_supported: "That plan cannot be bought here.",
  billing_not_configured: "Billing is not available right now. Try again later.",
  service_unavailable: "This is not available right now. Try again later.",
  stripe_price_mismatch: "Billing is not available right now. Try again later.",
  invalid_redirect_url: "Checkout could not be started for this site. Contact support.",
  bad_gateway: "The payment service could not be reached. Try again shortly.",
  upstream_unavailable: "The service could not be reached. Try again shortly.",
  network_error: "The request did not reach the server. Check your connection and try again.",
};

/** Codes whose API message says what to correct and quotes no secret. */
const WITH_DETAIL = new Set(["validation_failed", "invalid_endpoint", "invalid_scope"]);

/** One sentence a customer can act on, for any refusal. */
export function explain(result: ApiResult<unknown>): string {
  const { code, message, status } = result;
  if (code && EXPLANATIONS[code]) return EXPLANATIONS[code];
  if (code && WITH_DETAIL.has(code)) {
    return message ? `The details were not accepted: ${message}.` : "The details were not accepted.";
  }
  if (code === "invalid_request") return "The request was not accepted. Check the details and try again.";
  if (status >= 500) return "Something went wrong on our side. Nothing was changed. Try again shortly.";
  return code ? `The request was refused (${code}).` : `The request was refused (HTTP ${status}).`;
}

const LOOPBACK = new Set(["localhost", "127.0.0.1", "[::1]"]);

/**
 * The checkout or portal address exactly as the API returned it, or `null` if
 * it is not a web address a browser should be sent to. Nothing is built here.
 */
export function redirectTarget(value: unknown): string | null {
  if (typeof value !== "string") return null;
  let url: URL;
  try {
    url = new URL(value);
  } catch {
    return null;
  }
  if (url.username || url.password) return null;
  if (url.protocol === "https:") return value;
  return url.protocol === "http:" && LOOPBACK.has(url.hostname) ? value : null;
}

/** Run Credits as the API reports them, or converted from quarter-credits. */
export function credits(reported: unknown, quarterCredits: unknown): number | null {
  if (typeof reported === "number" && Number.isFinite(reported)) return reported;
  if (typeof quarterCredits === "number" && Number.isFinite(quarterCredits)) return quarterCredits / 4;
  return null;
}

export const formatCredits = (value: number | null): string =>
  value === null ? "Not reported" : value.toLocaleString("en-US", { maximumFractionDigits: 2 });

export function formatDate(value: unknown): string | null {
  if (typeof value !== "string") return null;
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) return null;
  return date.toLocaleDateString("en-US", { year: "numeric", month: "short", day: "numeric", timeZone: "UTC" });
}

export const titleCase = (value: string): string =>
  value ? value.charAt(0).toUpperCase() + value.slice(1) : value;
