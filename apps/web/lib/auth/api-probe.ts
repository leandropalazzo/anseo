// How the API answered one signed-in user (Story 66.2). Shared by the proxy,
// the sign-in routes and server-side reads. Nothing here is cached across
// requests.

export const API_BASE_URL = process.env.ANSEO_API_BASE_URL ?? "http://127.0.0.1:8080";

export type ProjectProbe =
  | { kind: "ok"; names: string[] }
  /** The token verified, but the API knows no such user or organization. */
  | { kind: "unmapped" }
  /** 401 from the API's authentication middleware, before any handler ran. */
  | { kind: "rejected" }
  | { kind: "select_organization" }
  /** Signed in, but the role or the API cannot list projects right now. */
  | { kind: "unavailable"; status: number };

async function errorCode(response: Response): Promise<string | null> {
  try {
    const body = (await response.clone().json()) as { error?: unknown };
    return typeof body.error === "string" ? body.error : null;
  } catch {
    return null;
  }
}

/** Signed in correctly, with no workspace: renewing the token cannot help. */
export async function unmappedIdentity(response: Response): Promise<boolean> {
  return response.status === 401 && (await errorCode(response)) === "identity_unmapped";
}

/** The only failure a call may be retried after: nothing was executed. */
export async function rejectedAtAuthentication(response: Response): Promise<boolean> {
  return response.status === 401 && (await errorCode(response)) === "auth_invalid";
}

/** The projects this user's token can see. */
export async function probeProjects(accessToken: string): Promise<ProjectProbe> {
  let response: Response;
  try {
    response = await fetch(`${API_BASE_URL}/v1/projects`, {
      headers: { Authorization: `Bearer ${accessToken}` },
      cache: "no-store",
    });
  } catch {
    return { kind: "unavailable", status: 0 };
  }
  if (await unmappedIdentity(response)) return { kind: "unmapped" };
  if (await rejectedAtAuthentication(response)) return { kind: "rejected" };
  if (response.status === 409 && (await errorCode(response)) === "organization_selection_required") {
    return { kind: "select_organization" };
  }
  if (!response.ok) return { kind: "unavailable", status: response.status };
  try {
    const data = (await response.json()) as { projects?: Array<{ name: string }> };
    return { kind: "ok", names: (data.projects ?? []).map((project) => project.name) };
  } catch {
    return { kind: "unavailable", status: response.status };
  }
}

/** The cookie's project only when this user can see it, else their first one. */
export function chooseProject(names: readonly string[], cookie: string | undefined): string | undefined {
  return cookie && names.includes(cookie) ? cookie : names[0];
}
