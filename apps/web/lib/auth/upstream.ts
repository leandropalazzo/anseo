// Every server-side call from a route handler or server render to the API
// (Story 66.2). Server-only.
//
// Hosted mode sends the signed-in user's access token and never the shared API
// key. Browser-supplied headers are never forwarded: the upstream headers are
// built here from scratch. Self-host mode behaves as before.
//
// AuthKit is imported lazily so self-host never loads it.

import { cache } from "react";

import { setupHeaders } from "@/lib/api";
import { getSelectedProject, PROJECT_COOKIE } from "@/lib/projects";

import {
  API_BASE_URL,
  chooseProject,
  probeProjects,
  rejectedAtAuthentication,
  unmappedIdentity,
} from "./api-probe";
import { isHostedMode } from "./mode";
import { expiredProjectCookieOptions, expiredSessionCookieOptions } from "./project-cookie";
import { coalesceRefreshes } from "./refresh-coalescer";

export interface ApiRequest {
  method?: string;
  /** Send a JSON content type. */
  json?: boolean;
  body?: string;
  /** Self-host only; hosted calls are never cached. */
  revalidate?: number;
}

const noStore = { "Cache-Control": "no-store" };

function unauthenticated(): Response {
  return Response.json(
    { error: "unauthenticated", message: "Sign in to continue." },
    { status: 401, headers: noStore },
  );
}

function noWorkspace(): Response {
  return Response.json(
    { error: "no_workspace", message: "This account has no workspace yet." },
    { status: 401, headers: noStore },
  );
}

/** Per request in server renders, so one page does not list projects repeatedly. */
const listProjects = cache(probeProjects);

async function hostedHeaders(path: string, token: string, json: boolean) {
  const headers: Record<string, string> = { Authorization: `Bearer ${token}` };
  if (json) headers["Content-Type"] = "application/json";
  if (path !== "/v1/projects") {
    const list = await listProjects(token);
    if (list.kind === "ok") {
      const project = chooseProject(list.names, await getSelectedProject());
      if (project) headers["X-Anseo-Project"] = project;
    }
  }
  return headers;
}

/**
 * A change aimed at a project the user can no longer see is refused rather than
 * applied to another one. Calls under `/v1/projects` name their own target.
 */
async function staleProject(path: string, token: string, method: string): Promise<boolean> {
  if (method === "GET" || method === "HEAD" || path.startsWith("/v1/projects")) return false;
  const cookie = await getSelectedProject();
  if (!cookie) return false;
  const list = await listProjects(token);
  return list.kind === "ok" && !list.names.includes(cookie);
}

async function projectUnavailable(): Promise<Response> {
  const { cookies } = await import("next/headers");
  (await cookies()).set(PROJECT_COOKIE, "", expiredProjectCookieOptions());
  return Response.json(
    {
      error: "project_unavailable",
      message: "The selected project is no longer available. Reload the page and try again.",
    },
    { status: 409, headers: noStore },
  );
}

async function sendWithToken(path: string, token: string, request: ApiRequest): Promise<Response> {
  const method = request.method ?? "GET";
  if (await staleProject(path, token, method)) return projectUnavailable();
  return fetch(`${API_BASE_URL}${path}`, {
    method,
    headers: await hostedHeaders(path, token, Boolean(request.json)),
    body: request.body,
    cache: "no-store",
  });
}

/** Only callable where cookies can be written: route handlers. */
export async function clearSession(): Promise<void> {
  const { cookies } = await import("next/headers");
  const store = await cookies();
  const name = process.env.WORKOS_COOKIE_NAME || "wos-session";
  store.set(name, "", expiredSessionCookieOptions());
  store.set(PROJECT_COOKIE, "", expiredProjectCookieOptions());
}

/**
 * A call as the signed-in user, for route handlers. Retries at most once, and
 * only when the API refused the token before doing anything; a mutation is never
 * repeated after any other status, a timeout or a network error.
 */
async function hostedFetch(path: string, request: ApiRequest): Promise<Response> {
  const { getWorkOS, refreshSession, withAuth } = await import("@workos-inc/authkit-nextjs");
  coalesceRefreshes(getWorkOS().userManagement);
  const session = await withAuth();
  if (!session.user || !session.accessToken) return unauthenticated();

  const first = await sendWithToken(path, session.accessToken, request);
  if (await unmappedIdentity(first)) return noWorkspace();
  if (!(await rejectedAtAuthentication(first))) return first;

  let token: string;
  try {
    const refreshed = await refreshSession();
    if (!refreshed.accessToken) throw new Error("no access token after refresh");
    token = refreshed.accessToken;
  } catch {
    await clearSession();
    return unauthenticated();
  }
  const second = await sendWithToken(path, token, request);
  if (await unmappedIdentity(second)) return noWorkspace();
  if (await rejectedAtAuthentication(second)) {
    // A freshly issued token is refused too: the session is of no use.
    await clearSession();
    return unauthenticated();
  }
  return second;
}

/** A route handler's upstream call, in either mode. */
export async function apiFetch(path: string, request: ApiRequest = {}): Promise<Response> {
  if (isHostedMode()) return hostedFetch(path, request);
  return fetch(`${API_BASE_URL}${path}`, {
    method: request.method ?? "GET",
    headers: await setupHeaders(Boolean(request.json)),
    body: request.body,
    ...(request.revalidate === undefined
      ? { cache: "no-store" as const }
      : { next: { revalidate: request.revalidate } }),
  });
}

/**
 * A hosted server-render read. Server components cannot persist a refreshed
 * cookie, so refreshing belongs to the proxy, which has already run.
 */
export async function hostedGetJson<T>(path: string): Promise<T> {
  const { withAuth } = await import("@workos-inc/authkit-nextjs");
  const session = await withAuth();
  if (!session.user || !session.accessToken) {
    const { redirect } = await import("next/navigation");
    redirect("/login");
  }
  const response = await sendWithToken(path, session.accessToken as string, {});
  if (!response.ok) {
    throw new Error(`GET ${path} -> ${response.status} ${response.statusText}`);
  }
  return (await response.json()) as T;
}

/** An upstream refusal rebuilt for the browser: status and body, not its headers. */
export async function relayRefusal(upstream: Response): Promise<Response> {
  return new Response(await upstream.text(), {
    status: upstream.status,
    headers: { "Content-Type": "application/json", ...noStore },
  });
}
