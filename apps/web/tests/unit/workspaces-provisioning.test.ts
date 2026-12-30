import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { AuthConfigError, isSelfServeProvisioningEnabled, validateAuthConfig } from "@/lib/auth/mode";

const mockWithAuth = vi.fn();
const mockRefreshSession = vi.fn();

vi.mock("@workos-inc/authkit-nextjs", () => ({
  withAuth: (...args: unknown[]) => mockWithAuth(...args),
  refreshSession: (...args: unknown[]) => mockRefreshSession(...args),
}));

import { API_BASE_URL } from "@/lib/auth/api-probe";
import { POST } from "@/app/api/workspaces/route";

const HOSTED_ENV: Record<string, string> = {
  ANSEO_WEB_AUTH_MODE: "workos",
  WORKOS_CLIENT_ID: "client_test",
  WORKOS_API_KEY: "sk_test_123",
  WORKOS_COOKIE_PASSWORD: "a".repeat(32),
  NEXT_PUBLIC_WORKOS_REDIRECT_URI: "http://localhost:3100/callback",
  TURNSTILE_SECRET_KEY: "turnstile_secret",
  NEXT_PUBLIC_TURNSTILE_SITE_KEY: "turnstile_site",
};

describe("ANSEO_SELF_SERVE_PROVISIONING switch", () => {
  it("defaults to false whenever unset in every environment", () => {
    expect(isSelfServeProvisioningEnabled({})).toBe(false);
    expect(isSelfServeProvisioningEnabled({ NODE_ENV: "development" })).toBe(false);
    expect(isSelfServeProvisioningEnabled({ NODE_ENV: "production" })).toBe(false);
  });

  it("parses explicit on/off values", () => {
    for (const v of ["on", "true", "1"]) {
      expect(isSelfServeProvisioningEnabled({ ANSEO_SELF_SERVE_PROVISIONING: v })).toBe(true);
    }
    for (const v of ["off", "false", "0", ""]) {
      expect(isSelfServeProvisioningEnabled({ ANSEO_SELF_SERVE_PROVISIONING: v })).toBe(false);
    }
  });

  it("rejects upper-case values, as the API does", () => {
    for (const v of ["ON", "OFF", "True"]) {
      expect(() => isSelfServeProvisioningEnabled({ ANSEO_SELF_SERVE_PROVISIONING: v })).toThrow(AuthConfigError);
    }
  });

  it("rejects unknown values at boot in validateAuthConfig", () => {
    expect(() =>
      validateAuthConfig({ ...HOSTED_ENV, ANSEO_SELF_SERVE_PROVISIONING: "maybe" }),
    ).toThrow(AuthConfigError);
    expect(() =>
      validateAuthConfig({ ANSEO_SELF_SERVE_PROVISIONING: "maybe" }),
    ).toThrow(AuthConfigError);
  });
});

describe("POST /api/workspaces BFF route", () => {
  const originalEnv = { ...process.env };
  const fetchMock = vi.fn();

  beforeEach(() => {
    vi.stubGlobal("fetch", fetchMock);
    mockWithAuth.mockReset();
    mockRefreshSession.mockReset();
    fetchMock.mockReset();
  });

  afterEach(() => {
    process.env = { ...originalEnv };
    vi.unstubAllGlobals();
  });

  function setHostedEnv(provisioning?: string) {
    process.env = {
      ...originalEnv,
      ...HOSTED_ENV,
      ANSEO_API_BASE_URL: "http://127.0.0.1:8787",
    };
    if (provisioning !== undefined) {
      process.env.ANSEO_SELF_SERVE_PROVISIONING = provisioning;
    } else {
      delete process.env.ANSEO_SELF_SERVE_PROVISIONING;
    }
  }

  it("returns 404 in self-host mode", async () => {
    process.env = { NODE_ENV: "test" };
    const req = new Request("http://localhost:3100/api/workspaces", {
      method: "POST",
      body: JSON.stringify({ turnstile_token: "tok" }),
    });
    const res = await POST(req);
    expect(res.status).toBe(404);
    expect(fetchMock).not.toHaveBeenCalled();
  });

  it("rejects cross-origin requests with 403 cross_origin_forbidden", async () => {
    setHostedEnv("on");
    const req = new Request("http://localhost:3100/api/workspaces", {
      method: "POST",
      headers: { Origin: "https://evil.example" },
      body: JSON.stringify({ turnstile_token: "tok" }),
    });
    const res = await POST(req);
    expect(res.status).toBe(403);
    expect(await res.json()).toMatchObject({ error: "cross_origin_forbidden" });
    expect(fetchMock).not.toHaveBeenCalled();
  });

  it("returns 403 provisioning_disabled when switch is unset or off", async () => {
    setHostedEnv(undefined);
    mockWithAuth.mockResolvedValue({ user: { id: "user_1", email: "new@example.com" }, accessToken: "jwt_access_123" });
    const req = new Request("http://localhost:3100/api/workspaces", {
      method: "POST",
      headers: { Origin: "http://localhost:3100" },
      body: JSON.stringify({ turnstile_token: "tok" }),
    });
    const res = await POST(req);
    expect(res.status).toBe(403);
    expect(await res.json()).toMatchObject({ error: "provisioning_disabled" });
    expect(fetchMock).not.toHaveBeenCalled();
  });

  it("forwards Bearer token and Turnstile token (never API key or verified flag) and refreshes session", async () => {
    setHostedEnv("on");
    mockWithAuth.mockResolvedValue({
      user: { id: "user_1", email: "new@example.com" },
      accessToken: "jwt_access_123",
    });
    fetchMock.mockResolvedValue(
      new Response(
        JSON.stringify({
          org_id: "00000000-0000-0000-0000-000000000001",
          organization_slug: "acme",
          role: "owner",
          workos_organization_id: "org_workos_123",
          session_refresh_required: true,
        }),
        { status: 201, headers: { "Content-Type": "application/json" } },
      ),
    );
    mockRefreshSession.mockResolvedValue({});

    const req = new Request("http://localhost:3100/api/workspaces", {
      method: "POST",
      headers: {
        Origin: "http://localhost:3100",
        "X-Anseo-Api-Key": "should-not-forward",
      },
      body: JSON.stringify({
        workspace_name: "Acme",
        turnstile_token: "ts_tok_123",
        verified: true,
      }),
    });
    const res = await POST(req);
    expect(res.status).toBe(201);
    expect(fetchMock).toHaveBeenCalledTimes(1);
    const [url, init] = fetchMock.mock.calls[0] as [string, RequestInit];
    expect(url).toBe(`${API_BASE_URL}/v1/workspaces`);
    expect(init.headers).toEqual({
      Authorization: "Bearer jwt_access_123",
      "Content-Type": "application/json",
    });
    expect(JSON.parse(init.body as string)).toEqual({
      workspace_name: "Acme",
      turnstile_token: "ts_tok_123",
    });
    expect(mockRefreshSession).toHaveBeenCalledWith({ organizationId: "org_workos_123" });
  });

  it("forwards the platform client address only when both header settings are present", async () => {
    setHostedEnv("on");
    mockWithAuth.mockResolvedValue({ user: { id: "user_1", email: "new@example.com" }, accessToken: "jwt_access_123" });
    const ok = () => new Response(JSON.stringify({ org_id: "o", organization_slug: "s", role: "owner" }), { status: 201 });
    const call = () =>
      POST(
        new Request("http://localhost:3100/api/workspaces", {
          method: "POST",
          headers: {
            Origin: "http://localhost:3100",
            "Fly-Client-IP": "198.51.100.7",
            "X-Forwarded-For": "203.0.113.99",
          },
          body: JSON.stringify({ turnstile_token: "ts_tok" }),
        }),
      );

    fetchMock.mockImplementation(async () => ok());
    await call();
    let headers = (fetchMock.mock.calls[0]![1] as { headers: Record<string, string> }).headers as Record<string, string>;
    expect(headers["x-client-ip"]).toBeUndefined();

    process.env.ANSEO_WEB_CLIENT_IP_SOURCE_HEADER = "Fly-Client-IP";
    process.env.ANSEO_CLIENT_IP_HEADER = "X-Client-IP";
    fetchMock.mockClear();
    await call();
    headers = (fetchMock.mock.calls[0]![1] as { headers: Record<string, string> }).headers as Record<string, string>;
    expect(headers["x-client-ip"]).toBe("198.51.100.7");
    delete process.env.ANSEO_WEB_CLIENT_IP_SOURCE_HEADER;
    delete process.env.ANSEO_CLIENT_IP_HEADER;
  });

  it("forwards 429 with Retry-After and 409 invitation_pending", async () => {
    setHostedEnv("on");
    mockWithAuth.mockResolvedValue({
      user: { id: "user_1", email: "new@example.com" },
      accessToken: "jwt_access_123",
    });
    fetchMock.mockResolvedValueOnce(
      new Response(JSON.stringify({ error: "rate_limited" }), {
        status: 429,
        headers: { "Content-Type": "application/json", "Retry-After": "42" },
      }),
    );
    const res429 = await POST(
      new Request("http://localhost:3100/api/workspaces", {
        method: "POST",
        headers: { Origin: "http://localhost:3100" },
        body: JSON.stringify({ turnstile_token: "ts_tok" }),
      }),
    );
    expect(res429.status).toBe(429);
    expect(res429.headers.get("retry-after")).toBe("42");

    fetchMock.mockResolvedValueOnce(
      new Response(
        JSON.stringify({ error: "invitation_pending", redirect_to: "/invite" }),
        { status: 409, headers: { "Content-Type": "application/json" } },
      ),
    );
    const res409 = await POST(
      new Request("http://localhost:3100/api/workspaces", {
        method: "POST",
        headers: { Origin: "http://localhost:3100" },
        body: JSON.stringify({ turnstile_token: "ts_tok" }),
      }),
    );
    expect(res409.status).toBe(409);
    expect(await res409.json()).toMatchObject({
      error: "invitation_pending",
      redirect_to: "/invite",
    });
  });
});
