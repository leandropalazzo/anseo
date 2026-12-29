// Browser-safe client for the Citation Intelligence BFF routes. No server-only
// imports: every call goes to a same-origin `/api/...` path.

import { compareOf } from "@/lib/dashboards/filters";
import { sanitizeText } from "@/lib/dashboards/sanitize";
import type {
  AskResponse,
  CreatedShareLink,
  Dashboard,
  DashboardDataResponse,
  DashboardList,
  DashboardPermissions,
  DashboardTemplate,
  DashboardWidget,
  GlobalFilters,
  LayoutItem,
  NewWidgetRequest,
  RecipeDetail,
  RecipeListResponse,
  ShareLink,
  SharedDashboardResponse,
  WidgetParams,
  WidgetSpec,
} from "@/lib/dashboards/types";

export class ApiError extends Error {
  constructor(
    readonly status: number,
    readonly code: string,
    message: string,
    readonly retryAfterSeconds: number | null = null,
  ) {
    super(message);
    this.name = "ApiError";
  }
}

export const BILLING_DENIED_MESSAGE = "Billing analytics are only visible to owners, admins, and billing members.";

export type WithheldCode = "billing_forbidden" | "brand_forbidden";

/** The caller may not see this widget's data at all. */
export function isWithheld(code: string | null | undefined): code is WithheldCode {
  return code === "billing_forbidden" || code === "brand_forbidden";
}

/** Anything but an explicit `true` means the caller does not hold it. */
export function parsePermissions(value: unknown): DashboardPermissions {
  const record = (typeof value === "object" && value !== null ? value : {}) as Record<string, unknown>;
  return {
    can_write: record.can_write === true,
    can_view_billing: record.can_view_billing === true,
    can_share: record.can_share === true,
    can_duplicate: record.can_duplicate === true,
  };
}

/** The API's `auth_forbidden` details that only a billing analysis can cause. */
const BILLING_DENIALS: ReadonlyArray<RegExp> = [
  /not permitted to perform billing[_:]read/,
  /includes a widget this operator is not permitted to copy or share/,
  /needs data this operator is not permitted to read/,
];

interface ErrorBody {
  error?: unknown;
  message?: unknown;
  detail?: unknown;
  retry_after_seconds?: unknown;
  missing_parameters?: unknown;
  unused_parameters?: unknown;
  type_mismatches?: unknown;
}

function parameterMessage(body: ErrorBody): string | null {
  const parts: string[] = [];
  if (Array.isArray(body.missing_parameters) && body.missing_parameters.length > 0) {
    parts.push(`missing ${body.missing_parameters.join(", ")}`);
  }
  if (Array.isArray(body.unused_parameters) && body.unused_parameters.length > 0) {
    parts.push(`not accepted: ${body.unused_parameters.join(", ")}`);
  }
  if (Array.isArray(body.type_mismatches)) {
    for (const item of body.type_mismatches as Array<{ parameter?: string; expected?: string }>) {
      parts.push(`${item.parameter ?? "parameter"} must be ${item.expected ?? "valid"}`);
    }
  }
  return parts.length > 0 ? `Check these settings: ${parts.join("; ")}.` : null;
}

function retryAfter(response: Response, body: ErrorBody): number | null {
  for (const raw of [body.retry_after_seconds, response.headers.get("Retry-After")]) {
    const seconds = typeof raw === "number" ? raw : Number.parseInt(String(raw ?? ""), 10);
    if (Number.isFinite(seconds) && seconds > 0) return Math.ceil(seconds);
  }
  // Retry-After may also be an HTTP date.
  const header = response.headers.get("Retry-After");
  const at = header && /^[A-Za-z]/.test(header) ? Date.parse(header) : Number.NaN;
  const untilAt = Math.ceil((at - Date.now()) / 1000);
  if (Number.isFinite(untilAt) && untilAt > 0) return untilAt;
  return null;
}

async function request<T>(method: string, path: string, body?: unknown): Promise<T> {
  let response: Response;
  try {
    response = await fetch(path, {
      method,
      cache: "no-store",
      headers: body === undefined ? undefined : { "Content-Type": "application/json" },
      body: body === undefined ? undefined : JSON.stringify(body),
    });
  } catch {
    throw new ApiError(0, "network_error", "The dashboard could not be reached. Try again.");
  }
  if (response.status === 204) return undefined as T;
  const payload: unknown = await response.json().catch(() => null);
  if (!response.ok) {
    const error = (payload ?? {}) as ErrorBody;
    // `error` is a code string, or `{ code, message }`.
    const nested = (typeof error.error === "object" && error.error !== null ? error.error : {}) as {
      code?: unknown;
      message?: unknown;
    };
    const rawCode = typeof error.error === "string" ? error.error : nested.code;
    const rawMessage = error.message ?? error.detail ?? nested.message;
    const isBilling403 =
      rawCode === "billing_forbidden" ||
      (response.status === 403 &&
        typeof rawMessage === "string" &&
        BILLING_DENIALS.some((pattern) => pattern.test(rawMessage)));
    const code = isBilling403
      ? "billing_forbidden"
      : typeof rawCode === "string"
        ? rawCode
        : "request_failed";
    const message = isBilling403
      ? BILLING_DENIED_MESSAGE
      : (parameterMessage(error) ??
        (typeof rawMessage === "string" ? rawMessage : "The request could not be completed."));
    throw new ApiError(response.status, code, sanitizeText(message), retryAfter(response, error));
  }
  if (payload === null) {
    throw new ApiError(response.status, "invalid_response", "The response could not be read.");
  }
  return payload as T;
}

const id = encodeURIComponent;
const dashboardPath = (dashboardId: string) => `/api/dashboards/${id(dashboardId)}`;

export async function listDashboards(): Promise<DashboardList> {
  const out = await request<Partial<DashboardList>>("GET", "/api/dashboards");
  return { dashboards: out.dashboards ?? [], permissions: parsePermissions(out.permissions) };
}

export const listTemplates = async (): Promise<DashboardTemplate[]> =>
  (await request<{ templates: DashboardTemplate[] }>("GET", "/api/dashboard-templates")).templates ?? [];

export const getDashboard = (dashboardId: string) =>
  request<Dashboard>("GET", dashboardPath(dashboardId));

export const getDashboardData = (dashboardId: string, filters?: GlobalFilters) => {
  const query = new URLSearchParams();
  if (filters) {
    // Marks a session override, including the empty set, so omitted saved
    // filters are cleared for this read and nothing is stored.
    query.set("override", "true");
    if (filters.window_days !== undefined) query.set("window_days", String(filters.window_days));
    if (filters.end_date) query.set("end_date", filters.end_date);
    if (filters.providers?.length) query.set("providers", filters.providers.join(","));
    if (filters.domain) query.set("domain", filters.domain);
    if (filters.compare) query.set("compare", compareOf(filters));
  }
  const suffix = query.size > 0 ? "?" + query.toString() : "";
  return request<DashboardDataResponse>("GET", dashboardPath(dashboardId) + "/data" + suffix);
};

export const createDashboard = (body: {
  name?: string;
  description?: string;
  template_id?: string;
}) => request<Dashboard>("POST", "/api/dashboards", body);

export const updateDashboard = (
  dashboardId: string,
  body: { name?: string; description?: string | null; global_filters?: GlobalFilters },
) => request<Dashboard>("PATCH", dashboardPath(dashboardId), body);

export const deleteDashboard = (dashboardId: string) =>
  request<void>("DELETE", dashboardPath(dashboardId));

export const duplicateDashboard = (dashboardId: string) =>
  request<Dashboard>("POST", `${dashboardPath(dashboardId)}/duplicate`);

export const setDashboardPinned = (dashboardId: string, pinned: boolean) =>
  request<Dashboard>("POST", `${dashboardPath(dashboardId)}/${pinned ? "pin" : "unpin"}`);

export const saveLayout = (dashboardId: string, layout: LayoutItem[]) =>
  request<Dashboard>("PUT", `${dashboardPath(dashboardId)}/layout`, layout);

/** Stores the recipe binding, its parameters and its presentation; never results. */
export const addWidget = (dashboardId: string, widget: NewWidgetRequest) => {
  const { recipe_id, recipe_version, widget_type, title, params, x, y, w, h } = widget;
  const body: NewWidgetRequest = {
    recipe_id,
    recipe_version,
    widget_type,
    title,
    params,
    x,
    y,
    w,
    h,
  };
  return request<DashboardWidget>("POST", `${dashboardPath(dashboardId)}/widgets`, body);
};

export const removeWidget = (dashboardId: string, widgetId: string) =>
  request<void>("DELETE", `${dashboardPath(dashboardId)}/widgets/${id(widgetId)}`);

export const listShareLinks = async (dashboardId: string): Promise<ShareLink[]> =>
  (await request<{ share_links: ShareLink[] }>("GET", `${dashboardPath(dashboardId)}/share-links`))
    .share_links ?? [];

export const createShareLink = (dashboardId: string, expiresInDays: number) =>
  request<CreatedShareLink>("POST", `${dashboardPath(dashboardId)}/share-links`, {
    expires_in_days: expiresInDays,
  });

export const revokeShareLink = (dashboardId: string, linkId: string) =>
  request<void>("DELETE", `${dashboardPath(dashboardId)}/share-links/${id(linkId)}`);

export const getSharedDashboard = (token: string) =>
  request<SharedDashboardResponse>("GET", `/api/shared/dashboards/${id(token)}`);

export const searchRecipes = (query = "") =>
  request<RecipeListResponse>(
    "GET",
    query.trim()
      ? `/api/analytics/recipes?q=${encodeURIComponent(query.trim())}`
      : "/api/analytics/recipes",
  );

export const getRecipe = (recipeId: string) =>
  request<RecipeDetail>("GET", `/api/analytics/recipes/${id(recipeId)}`);

export const runRecipe = (recipeId: string, parameters: WidgetParams) =>
  request<WidgetSpec>("POST", `/api/analytics/recipes/${id(recipeId)}/run`, { parameters });

export const askAnalytics = (question: string) =>
  request<AskResponse>("POST", "/api/analytics/ask", { question });

export function errorMessage(error: unknown): string {
  return error instanceof ApiError ? error.message : "Something went wrong. Try again.";
}
