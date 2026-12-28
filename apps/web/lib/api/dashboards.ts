// Browser-safe client for the Citation Intelligence BFF routes. No server-only
// imports: every call goes to a same-origin `/api/...` path.

import { sanitizeText } from "@/lib/dashboards/sanitize";
import type {
  AskResponse,
  CreatedShareLink,
  Dashboard,
  DashboardDataResponse,
  DashboardSummary,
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

const ROLE_HEADER = "X-Anseo-Role";
const ROLE_COOKIE = "anseo_role";
const WRITE_ROLES: ReadonlySet<string> = new Set(["owner", "admin", "operator", "local"]);

/** No role at all means a local, single-operator deployment. */
export function canWriteDashboards(role: string | null | undefined): boolean {
  if (!role) return true;
  return WRITE_ROLES.has(role.toLowerCase());
}

export function readRoleCookie(): string | null {
  if (typeof document === "undefined") return null;
  const match = document.cookie
    .split(";")
    .map((part) => part.trim().split("="))
    .find(([name]) => name === ROLE_COOKIE);
  return match?.[1]?.toLowerCase() ?? null;
}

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

export interface WithRole<T> {
  data: T;
  role: string | null;
}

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
  return null;
}

async function request<T>(method: string, path: string, body?: unknown): Promise<WithRole<T>> {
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
  const role = response.headers.get(ROLE_HEADER) ?? readRoleCookie();
  if (response.status === 204) return { data: undefined as T, role };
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
      (response.status === 403 && typeof rawMessage === "string" && /billing/i.test(rawMessage));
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
  return { data: payload as T, role };
}

async function data<T>(method: string, path: string, body?: unknown): Promise<T> {
  return (await request<T>(method, path, body)).data;
}

const id = encodeURIComponent;
const dashboardPath = (dashboardId: string) => `/api/dashboards/${id(dashboardId)}`;

export async function listDashboards(): Promise<WithRole<DashboardSummary[]>> {
  const out = await request<{ dashboards: DashboardSummary[] }>("GET", "/api/dashboards");
  return { data: out.data.dashboards ?? [], role: out.role };
}

export const listTemplates = async (): Promise<DashboardTemplate[]> =>
  (await data<{ templates: DashboardTemplate[] }>("GET", "/api/dashboard-templates")).templates ?? [];

export const getDashboard = (dashboardId: string) =>
  request<Dashboard>("GET", dashboardPath(dashboardId));

export const getDashboardData = (dashboardId: string) =>
  data<DashboardDataResponse>("GET", `${dashboardPath(dashboardId)}/data`);

export const createDashboard = (body: {
  name?: string;
  description?: string;
  template_id?: string;
}) => data<Dashboard>("POST", "/api/dashboards", body);

export const updateDashboard = (
  dashboardId: string,
  body: { name?: string; description?: string | null; global_filters?: GlobalFilters },
) => data<Dashboard>("PATCH", dashboardPath(dashboardId), body);

export const deleteDashboard = (dashboardId: string) =>
  data<void>("DELETE", dashboardPath(dashboardId));

export const duplicateDashboard = (dashboardId: string) =>
  data<Dashboard>("POST", `${dashboardPath(dashboardId)}/duplicate`);

export const setDashboardPinned = (dashboardId: string, pinned: boolean) =>
  data<Dashboard>("POST", `${dashboardPath(dashboardId)}/${pinned ? "pin" : "unpin"}`);

export const saveLayout = (dashboardId: string, layout: LayoutItem[]) =>
  data<Dashboard>("PUT", `${dashboardPath(dashboardId)}/layout`, layout);

export const addWidget = (dashboardId: string, widget: NewWidgetRequest) =>
  data<DashboardWidget>("POST", `${dashboardPath(dashboardId)}/widgets`, widget);

export const removeWidget = (dashboardId: string, widgetId: string) =>
  data<void>("DELETE", `${dashboardPath(dashboardId)}/widgets/${id(widgetId)}`);

export const listShareLinks = async (dashboardId: string): Promise<ShareLink[]> =>
  (await data<{ share_links: ShareLink[] }>("GET", `${dashboardPath(dashboardId)}/share-links`))
    .share_links ?? [];

export const createShareLink = (dashboardId: string, expiresInDays: number) =>
  data<CreatedShareLink>("POST", `${dashboardPath(dashboardId)}/share-links`, {
    expires_in_days: expiresInDays,
  });

export const revokeShareLink = (dashboardId: string, linkId: string) =>
  data<void>("DELETE", `${dashboardPath(dashboardId)}/share-links/${id(linkId)}`);

export const getSharedDashboard = (token: string) =>
  data<SharedDashboardResponse>("GET", `/api/shared/dashboards/${id(token)}`);

export const searchRecipes = (query = "") =>
  data<RecipeListResponse>(
    "GET",
    query.trim()
      ? `/api/analytics/recipes?q=${encodeURIComponent(query.trim())}`
      : "/api/analytics/recipes",
  );

export const getRecipe = (recipeId: string) =>
  data<RecipeDetail>("GET", `/api/analytics/recipes/${id(recipeId)}`);

export const runRecipe = (recipeId: string, parameters: WidgetParams) =>
  data<WidgetSpec>("POST", `/api/analytics/recipes/${id(recipeId)}/run`, { parameters });

export const askAnalytics = (question: string) =>
  data<AskResponse>("POST", "/api/analytics/ask", { question });

export function errorMessage(error: unknown): string {
  return error instanceof ApiError ? error.message : "Something went wrong. Try again.";
}
