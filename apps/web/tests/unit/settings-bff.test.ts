// @vitest-environment node
// Story 66.7: the hosted routes for billing, project provider keys and
// analytics model keys. They act only for a signed-in user, send that user's
// access token and never an API key, refuse writes without proof of same
// origin, pass the API's refusals through, and never log or echo a secret.

import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";

import { projectIdOf, projectUuidOf } from "../support/fake-settings.mjs";
import {
  forwardedHeaders,
  ORIGIN,
  request,
  sameOrigin,
  serve,
  sessionCookie,
  startHosted,
  stubSelfHost,
  type Hosted,
  type Jar,
} from "../support/hosted";

vi.mock("next/headers", async () => (await import("../support/hosted")).nextHeaders);

let hosted: Hosted;
beforeAll(async () => {
  hosted = await startHosted();
});
afterAll(() => hosted.close());
beforeEach(() => {
  hosted.api.state.requests.length = 0;
  hosted.api.state.override = null;
  Object.assign(hosted.api.state.settings, {
    plans: { org_test_a: "agency", org_test_b: "starter", org_test_c: "free" },
    providerKeys: {},
    analytics: {},
  });
});
afterEach(() => vi.restoreAllMocks());

// The id as the project list gives it (a ULID), which is what the screen puts
// in this app's route, and as the API's provider-key routes read it (a UUID).
const PROJECT = projectIdOf("alpha-brand");
const PROJECT_UUID = projectUuidOf("alpha-brand");
const KEYS = `/api/projects/${PROJECT}/providers/byo-key`;
const UPSTREAM_KEYS = `/v1/projects/${PROJECT_UUID}/providers/byo-key`;
const SECRET = "sk-test-NEVER-SHOWN-0123456789wxyz";

type Handler = (request: Request, context: { params: Promise<{ id: string }> }) => Promise<Response>;

interface Route {
  method: "GET" | "POST" | "DELETE";
  /** This app's route, with any query. */
  path: string;
  /** The API path it must call. */
  upstream: string;
  body?: unknown;
  /** A user whose role and plan the API accepts for it. */
  user: string;
  load: () => Promise<unknown>;
}

const handlerOf = async (route: Route, method: string = route.method): Promise<Handler> =>
  ((await route.load()) as Record<string, Handler>)[method];

const ROUTES: Route[] = [
  {
    method: "GET",
    path: "/api/billing/credits",
    upstream: "/v1/billing/credits",
    user: "olivia",
    load: () => import("@/app/api/billing/credits/route"),
  },
  {
    method: "POST",
    path: "/api/billing/checkout",
    upstream: "/v1/billing/checkout",
    body: { plan: "starter", interval: "month" },
    // The Free plan: an organization with a subscription is sent to the portal.
    user: "pat",
    load: () => import("@/app/api/billing/checkout/route"),
  },
  {
    method: "POST",
    path: "/api/billing/credit-packs/checkout",
    upstream: "/v1/billing/credit-packs/checkout",
    body: { pack_sku: "boost_750" },
    user: "olivia",
    load: () => import("@/app/api/billing/credit-packs/checkout/route"),
  },
  {
    method: "POST",
    path: "/api/billing/portal",
    upstream: "/v1/billing/portal",
    body: {},
    user: "olivia",
    load: () => import("@/app/api/billing/portal/route"),
  },
  {
    method: "GET",
    path: KEYS,
    upstream: UPSTREAM_KEYS,
    user: "olivia",
    load: () => import("@/app/api/projects/[id]/providers/byo-key/route"),
  },
  {
    method: "POST",
    path: KEYS,
    upstream: UPSTREAM_KEYS,
    body: { provider: "openai", api_key: SECRET },
    user: "olivia",
    load: () => import("@/app/api/projects/[id]/providers/byo-key/route"),
  },
  {
    method: "GET",
    path: "/api/analytics/byok",
    upstream: "/v1/analytics/byok",
    user: "olivia",
    load: () => import("@/app/api/analytics/byok/route"),
  },
  {
    method: "POST",
    path: "/api/analytics/byok",
    upstream: "/v1/analytics/byok",
    body: { base_url: "https://llm.example.test/v1", model: "model-a", api_key: SECRET },
    user: "olivia",
    load: () => import("@/app/api/analytics/byok/route"),
  },
];

/** Routes that only succeed once something is stored. */
const AFTER_SAVE: Route[] = [
  {
    method: "DELETE",
    path: `${KEYS}?provider=openai`,
    upstream: UPSTREAM_KEYS,
    user: "olivia",
    load: () => import("@/app/api/projects/[id]/providers/byo-key/route"),
  },
  {
    method: "POST",
    path: "/api/analytics/byok/use-managed-default",
    upstream: "/v1/analytics/byok/use-managed-default",
    user: "olivia",
    load: () => import("@/app/api/analytics/byok/use-managed-default/route"),
  },
  {
    method: "DELETE",
    path: "/api/analytics/byok",
    upstream: "/v1/analytics/byok",
    user: "olivia",
    load: () => import("@/app/api/analytics/byok/route"),
  },
];

const ALL = [...ROUTES, ...AFTER_SAVE];
const WRITES = ALL.filter((route) => route.method !== "GET");
const label = (route: Route) => `${route.method} ${route.path.split("?")[0].replace(PROJECT, ":id")}`;

/** Make the next handler see this user's session, as the proxy leaves it. */
async function signIn(user: string): Promise<string> {
  const { sealed, accessToken } = await sessionCookie(hosted, user);
  const jar: Jar = new Map([["wos-session", sealed]]);
  const incoming = request("/api/projects", { cookies: jar });
  const { proxy } = await import("@/proxy");
  serve(forwardedHeaders(incoming, await proxy(incoming)));
  return accessToken;
}

/** No session at all, as for a client that only holds an API key. */
async function signedOut(): Promise<void> {
  const incoming = request("/login");
  const { proxy } = await import("@/proxy");
  serve(forwardedHeaders(incoming, await proxy(incoming)));
}

async function call(route: Route, headers: Record<string, string> = sameOrigin) {
  const handler = await handlerOf(route);
  const incoming = request(route.path, {
    method: route.method,
    headers: route.body === undefined ? headers : { "content-type": "application/json", ...headers },
    body: route.body === undefined ? undefined : JSON.stringify(route.body),
  });
  const response = await handler(incoming, { params: Promise.resolve({ id: PROJECT }) });
  return { incoming, response };
}

const apiCalls = () => hosted.api.state.requests;
/** Provider-key metadata the fake API holds, by organization. */
const storedKeys = () => hosted.api.state.settings.providerKeys as Record<string, unknown[] | undefined>;
/** Calls to the API other than the project list the upstream helper reads. */
const settingsCalls = () => apiCalls().filter((c) => c.path !== "/v1/projects");

/** Store a provider key and an analytics endpoint as the owner. */
async function saveBoth() {
  await signIn("olivia");
  for (const route of ROUTES.filter((r) => r.method === "POST" && "api_key" in (r.body as object))) {
    expect((await call(route)).response.ok).toBe(true);
  }
  hosted.api.state.requests.length = 0;
}

describe("the signed-in user's token", () => {
  const expectUserToken = (route: Route, token: string) => {
    const sent = settingsCalls().filter((c) => c.path === route.upstream && c.method === route.method);
    expect(sent).toHaveLength(1);
    expect(sent[0].headers.authorization).toBe(`Bearer ${token}`);
    for (const made of apiCalls()) {
      expect(made.headers["x-anseo-api-key"]).toBeUndefined();
      expect(JSON.stringify(made.headers)).not.toContain(hosted.env.ANSEO_API_KEY);
    }
  };

  it.each(ROUTES.map((route) => [label(route), route] as const))("is what %s sends", async (_, route) => {
    const token = await signIn(route.user);
    const { response } = await call(route);
    expect(response.ok).toBe(true);
    expect(response.headers.get("Cache-Control")).toBe("no-store");
    expectUserToken(route, token);
  });

  it.each(AFTER_SAVE.map((route) => [label(route), route] as const))("is what %s sends", async (_, route) => {
    await saveBoth();
    const token = await signIn(route.user);
    const { response } = await call(route);
    expect(response.ok).toBe(true);
    expectUserToken(route, token);
  });

  it("is the only credential sent when the browser adds an identity of its own", async () => {
    await signIn("olivia");
    const { response } = await call(ROUTES[0], { ...sameOrigin, "x-anseo-project": "beta-brand", cookie: "x=forged" });
    expect(response.status).toBe(200);
    for (const made of apiCalls()) {
      expect(JSON.stringify(made.headers)).not.toContain("forged");
      expect(made.headers["x-anseo-project"] ?? "alpha-brand").toBe("alpha-brand");
    }
  });
});

describe("a request carrying an API key instead of a user session", () => {
  it.each(ALL.map((route) => [label(route), route] as const))("%s is refused with no session", async (_, route) => {
    await signedOut();
    const credentials: Array<Record<string, string>> = [
      { "x-anseo-api-key": "ak_live_project_key" },
      { authorization: "Bearer ak_live_project_key" },
    ];
    for (const credential of credentials) {
      const { incoming, response } = await call(route, { ...sameOrigin, ...credential });
      expect(response.status).toBe(403);
      expect((await response.json()).error).toBe("api_key_not_accepted");
      expect(incoming.bodyUsed).toBe(false);
    }
    expect(apiCalls()).toHaveLength(0);
  });

  it.each(ALL.map((route) => [label(route), route] as const))(
    "%s does not forward a key sent alongside a session",
    async (_, route) => {
      await signIn("olivia");
      const { response } = await call(route, { ...sameOrigin, "x-anseo-api-key": "ak_live_project_key" });
      expect(response.status).toBe(403);
      expect(apiCalls()).toHaveLength(0);
    },
  );

  it.each(ALL.map((route) => [label(route), route] as const))("%s answers 401 without any credential", async (_, route) => {
    await signedOut();
    const { response } = await call(route);
    expect(response.status).toBe(401);
    expect((await response.json()).error).toBe("unauthenticated");
    expect(apiCalls()).toHaveLength(0);
  });
});

describe("same-origin check on writes", () => {
  const REFUSED: Array<[string, Record<string, string>]> = [
    ["a cross-site request", { origin: "https://attacker.example", "sec-fetch-site": "cross-site" }],
    ["a same-site request from another origin", { origin: "https://other.127.0.0.1", "sec-fetch-site": "same-site" }],
    ["another origin without Sec-Fetch-Site", { origin: "https://attacker.example" }],
    ["neither Sec-Fetch-Site nor Origin", {}],
  ];

  for (const route of WRITES) {
    it.each(REFUSED)(`${label(route)} refuses %s before reading the body`, async (_, headers) => {
      await signIn(route.user);
      const { incoming, response } = await call(route, headers);
      expect(response.status).toBe(403);
      expect((await response.json()).error).toBe("cross_origin_forbidden");
      expect(response.headers.get("Cache-Control")).toBe("no-store");
      expect(incoming.bodyUsed).toBe(false);
      expect(apiCalls()).toHaveLength(0);
    });
  }

  it("leaves reads unaffected", async () => {
    await signIn("olivia");
    for (const route of ALL.filter((r) => r.method === "GET")) {
      expect((await call(route, {})).response.status).toBe(200);
    }
  });
});

describe("what the API answers is passed through", () => {
  const REFUSALS: Array<[number, string]> = [
    [400, "validation_failed"],
    [403, "auth_forbidden"],
    [403, "byok_requires_agency_or_enterprise"],
    [404, "key_not_found"],
    [409, "subscription_exists"],
    [422, "invalid_request"],
    [429, "rate_limited"],
    [500, "internal_error"],
    [503, "billing_not_configured"],
  ];

  for (const route of ALL) {
    it.each(REFUSALS)(`${label(route)} relays %i %s`, async (status, error) => {
      await signIn("olivia");
      hosted.api.state.override = (made) =>
        made.path === route.upstream ? { status, body: { error, message: "as the API said" } } : null;
      const { response } = await call(route);
      expect(response.status).toBe(status);
      expect(await response.json()).toEqual({ error, message: "as the API said" });
      // A refused write is not sent again.
      expect(settingsCalls()).toHaveLength(1);
    });
  }

  it("relays a role refusal: an Operator has no billing access", async () => {
    await signIn("alice");
    const { response } = await call(ROUTES[0]);
    expect(response.status).toBe(403);
    expect((await response.json()).error).toBe("auth_forbidden");
  });

  it("relays the plan refusal for a direct write on a plan without BYOK", async () => {
    hosted.api.state.settings.plans.org_test_a = "pro";
    await signIn("olivia");
    for (const route of ROUTES.filter((r) => r.method === "POST" && "api_key" in (r.body as object))) {
      const { response } = await call(route);
      expect(response.status).toBe(403);
      expect((await response.json()).error).toBe("byok_requires_agency_or_enterprise");
    }
    expect(JSON.stringify(hosted.api.state.settings)).not.toContain(SECRET.slice(-4));
  });

  it.each(["free", "starter", "pro"])("lists and removes stored keys for an organization now on %s", async (plan) => {
    await saveBoth();
    hosted.api.state.settings.plans.org_test_a = plan;
    await signIn("olivia");
    const list = ROUTES.find((r) => r.method === "GET" && r.path === KEYS) as Route;
    const before = await (await call(list)).response.json();
    expect(before.usable_on_plan).toBe(false);
    expect(before.keys).toHaveLength(1);
    expect(before.keys[0]).toMatchObject({ provider: "openai", project_id: PROJECT_UUID, key_hint: "wxyz" });
    expect((await call(AFTER_SAVE[0])).response.status).toBe(204);
    expect(await (await call(list)).response.json()).toEqual({ keys: [], usable_on_plan: false });
  });

  it.each([
    ["alice", 200],
    ["vera", 200],
    ["bill", 403],
  ])("relays the analytics metadata read for %s with %i, and refuses the changes", async (user, status) => {
    await saveBoth();
    await signIn(user);
    for (const route of [...ROUTES, ...AFTER_SAVE].filter((r) => r.path.startsWith("/api/analytics/"))) {
      const { response } = await call(route);
      const body = await response.json();
      expect(response.status, label(route)).toBe(route.method === "GET" ? status : 403);
      if (response.ok) {
        expect(Object.keys(body).sort()).toEqual(
          ["base_url", "configured", "key_hint", "model", "updated_at", "use_managed_default"],
        );
        expect(body.key_hint).toBe(SECRET.slice(-4));
      } else {
        expect(body.error).toBe("auth_forbidden");
      }
    }
  });

  it("keeps 204 for a removal", async () => {
    await saveBoth();
    await signIn("olivia");
    const { response } = await call(AFTER_SAVE[0]);
    expect(response.status).toBe(204);
    expect(await response.text()).toBe("");
  });
});

describe("what is sent upstream", () => {
  it("sets the checkout return addresses from the configured origin, not from the browser", async () => {
    await signIn("pat");
    const route: Route = {
      ...ROUTES[1],
      body: {
        plan: "pro",
        interval: "month",
        success_url: "https://attacker.example/thanks",
        cancel_url: "https://attacker.example/back",
      },
    };
    const { response } = await call(route);
    expect(response.status).toBe(200);
    const sent = JSON.parse(settingsCalls()[0].body);
    expect(sent).toEqual({
      plan: "pro",
      interval: "month",
      success_url: `${ORIGIN}/settings?section=billing&checkout=success`,
      cancel_url: `${ORIGIN}/settings?section=billing&checkout=cancelled`,
    });
    expect((await response.json()).checkout_url).toMatch(/^https:\/\/checkout\.stripe\.test\//);
  });

  it("refuses a checkout body that is not an object without calling the API", async () => {
    await signIn("pat");
    const handler = await handlerOf(ROUTES[1], "POST");
    const response = await handler(
      request("/api/billing/checkout", { method: "POST", headers: sameOrigin, body: "not json" }),
      { params: Promise.resolve({ id: PROJECT }) },
    );
    expect(response.status).toBe(400);
    expect(apiCalls()).toHaveLength(0);
  });

  it("passes on only the provider and scope when removing a key", async () => {
    await saveBoth();
    await signIn("olivia");
    await call({ ...AFTER_SAVE[0], path: `${KEYS}?provider=openai&scope=project&project_id=other&x=1` });
    expect(settingsCalls()[0].search).toBe("?provider=openai&scope=project");
  });

  it.each([
    "..",
    "alpha-brand",
    "%2e%2e",
    `${PROJECT}x`,
    `${PROJECT_UUID}x`,
    PROJECT.slice(0, 25),
    // 26 characters that are not a ULID: a letter its alphabet leaves out, and
    // a first character that would not fit in 128 bits.
    `${PROJECT.slice(0, 25)}U`,
    `${PROJECT.slice(0, 25)}l`,
    `8${PROJECT.slice(1)}`,
    `Z${PROJECT.slice(1)}`,
    PROJECT_UUID.replaceAll("-", ""),
    `{${PROJECT_UUID}}`,
    `${PROJECT}/..`,
    `${PROJECT}%2F..`,
    `${PROJECT}?scope=organization`,
  ])(
    "refuses the project id %s without calling the API",
    async (id) => {
      await signIn("olivia");
      const { GET, POST, DELETE } = await import("@/app/api/projects/[id]/providers/byo-key/route");
      for (const [method, handler] of [["GET", GET], ["POST", POST], ["DELETE", DELETE]] as const) {
        const response = await handler(
          request(`/api/projects/x/providers/byo-key`, {
            method,
            headers: sameOrigin,
            body: method === "POST" ? "{}" : undefined,
          }),
          { params: Promise.resolve({ id }) },
        );
        expect(response.status).toBe(404);
        expect((await response.json()).error).toBe("project_not_found");
      }
      expect(apiCalls()).toHaveLength(0);
    },
  );
});

describe("the project id from the project list", () => {
  const ULID = /^[0-7][0-9A-HJKMNP-TV-Z]{25}$/;
  const keysRoute = () => import("@/app/api/projects/[id]/providers/byo-key/route");
  const context = (id: string) => ({ params: Promise.resolve({ id }) });

  /** The signed-in user's projects, read through this app's own list route. */
  async function listed(): Promise<Array<{ project_id: string; name: string }>> {
    const { GET } = await import("@/app/api/projects/route");
    const response = await GET();
    expect(response.status).toBe(200);
    return ((await response.json()) as { projects: Array<{ project_id: string; name: string }> }).projects;
  }

  it("is a ULID, and reaches the API as the UUID with the same bytes on GET, POST and DELETE", async () => {
    await signIn("olivia");
    const projects = await listed();
    expect(projects.map((project) => project.name)).toEqual(["alpha-brand", "alpha-second"]);
    const { GET, POST, DELETE } = await keysRoute();

    for (const project of projects) {
      const id = project.project_id;
      expect(id).toMatch(ULID);
      // The fake API writes both spellings from the bytes, on its own.
      const uuid = projectUuidOf(project.name);
      const upstream = `/v1/projects/${uuid}/providers/byo-key`;
      const path = `/api/projects/${id}/providers/byo-key`;
      hosted.api.state.requests.length = 0;

      const saved = await POST(
        request(path, {
          method: "POST",
          headers: { "content-type": "application/json", ...sameOrigin },
          body: JSON.stringify({ provider: "openai", api_key: SECRET }),
        }),
        context(id),
      );
      expect(saved.status).toBe(201);
      expect(((await saved.json()) as { project_id: string }).project_id).toBe(uuid);

      const read = await GET(request(path), context(id));
      expect(read.status).toBe(200);
      const { keys } = (await read.json()) as { keys: Array<{ provider: string; project_id: string }> };
      expect(keys.map((key) => [key.provider, key.project_id])).toEqual([["openai", uuid]]);

      const removed = await DELETE(
        request(`${path}?provider=openai`, { method: "DELETE", headers: sameOrigin }),
        context(id),
      );
      expect(removed.status).toBe(204);

      const sent = settingsCalls();
      expect(sent.map((made) => [made.method, made.path])).toEqual([
        ["POST", upstream],
        ["GET", upstream],
        ["DELETE", upstream],
      ]);
      expect(sent[2].search).toBe("?provider=openai");
      // The listed spelling itself never reaches the API.
      for (const made of sent) expect(`${made.path}${made.search}`).not.toContain(id);
    }
    // Each project kept its own key until it was removed: nothing is left.
    expect(storedKeys().org_test_a).toEqual([]);
  });

  it("names the same project in lower case", async () => {
    await signIn("olivia");
    const { GET } = await keysRoute();
    const id = PROJECT.toLowerCase();
    expect(id).not.toBe(PROJECT);
    const response = await GET(request(`/api/projects/${id}/providers/byo-key`), context(id));
    expect(response.status).toBe(200);
    expect(settingsCalls().map((made) => made.path)).toEqual([UPSTREAM_KEYS]);
  });

  it("is still accepted as a UUID, and sent on as it is", async () => {
    await signIn("olivia");
    const { GET } = await keysRoute();
    const response = await GET(request(`/api/projects/${PROJECT_UUID}/providers/byo-key`), context(PROJECT_UUID));
    expect(response.status).toBe(200);
    expect(settingsCalls().map((made) => made.path)).toEqual([UPSTREAM_KEYS]);
  });

  it("of another organization's project is converted, and the API answers that it is not found", async () => {
    await signIn("olivia");
    const { GET, POST, DELETE } = await keysRoute();
    const id = projectIdOf("beta-brand");
    const path = `/api/projects/${id}/providers/byo-key`;
    const answers = [
      await GET(request(path), context(id)),
      await POST(
        request(path, {
          method: "POST",
          headers: { "content-type": "application/json", ...sameOrigin },
          body: JSON.stringify({ provider: "openai", api_key: SECRET }),
        }),
        context(id),
      ),
      await DELETE(request(`${path}?provider=openai`, { method: "DELETE", headers: sameOrigin }), context(id)),
    ];
    for (const response of answers) {
      expect(response.status).toBe(404);
      expect(((await response.json()) as { error: string }).error).toBe("project_not_found");
    }
    expect(settingsCalls().map((made) => made.path)).toEqual(
      Array(3).fill(`/v1/projects/${projectUuidOf("beta-brand")}/providers/byo-key`),
    );
    expect(storedKeys().org_test_b ?? []).toEqual([]);
  });

  it("is refused by the API itself in the listed spelling: that path reads only a UUID", async () => {
    // What would happen without the conversion. The fake answers as axum does
    // when `Path<Uuid>` cannot read the segment: 400, in plain text.
    const token = await signIn("olivia");
    const ask = (id: string, method = "GET") =>
      fetch(`${hosted.api.url}/v1/projects/${id}/providers/byo-key${method === "DELETE" ? "?provider=openai" : ""}`, {
        method,
        headers: { authorization: `Bearer ${token}`, "content-type": "application/json" },
        body: method === "POST" ? JSON.stringify({ provider: "openai", api_key: SECRET }) : undefined,
      });
    for (const method of ["GET", "POST", "DELETE"]) {
      for (const id of [PROJECT, PROJECT.toLowerCase()]) {
        const refused = await ask(id, method);
        expect(refused.status).toBe(400);
        expect(refused.headers.get("content-type")).toMatch(/^text\/plain/);
        expect(await refused.text()).toMatch(/^Invalid URL: /);
      }
    }
    expect(storedKeys().org_test_a ?? []).toEqual([]);
    expect((await ask(PROJECT_UUID)).status).toBe(200);
    // Neither spelling, and another organization's project: not found.
    expect((await ask("alpha-brand")).status).toBe(404);
    expect((await ask(projectIdOf("beta-brand"))).status).toBe(404);
    expect((await ask(projectUuidOf("beta-brand"))).status).toBe(404);
  });
});

describe("a saved secret", () => {
  const SAVES = ROUTES.filter((r) => r.method === "POST" && "api_key" in (r.body as object));

  it.each(SAVES.map((route) => [label(route), route] as const))(
    "%s is sent once and is in no response, log or stored state afterwards",
    async (_, route) => {
      const written: string[] = [];
      for (const method of ["log", "info", "warn", "error", "debug", "trace"] as const) {
        vi.spyOn(console, method).mockImplementation((...parts: unknown[]) => {
          written.push(parts.map(String).join(" "));
        });
      }
      for (const stream of [process.stdout, process.stderr]) {
        const write = stream.write.bind(stream);
        vi.spyOn(stream, "write").mockImplementation(((chunk: unknown, ...rest: unknown[]) => {
          written.push(String(chunk));
          return (write as (...parts: unknown[]) => boolean)(chunk, ...rest);
        }) as typeof stream.write);
      }

      await signIn("olivia");
      const saved = await call(route);
      const read = await call({ ...route, method: "GET", body: undefined });
      // Also when the API refuses the write.
      hosted.api.state.override = (made) =>
        made.method === "POST" && made.path === route.upstream
          ? { status: 500, body: { error: "internal_error", message: "the request could not be completed" } }
          : null;
      const failed = await call(route);

      expect(saved.response.ok).toBe(true);
      expect(failed.response.status).toBe(500);
      const sent = settingsCalls().filter((c) => c.method === "POST" && c.path === route.upstream);
      expect(sent[0].body).toContain(SECRET);
      for (const response of [saved.response, read.response, failed.response]) {
        const text = await response.text();
        expect(text).not.toContain(SECRET);
        expect(JSON.stringify([...response.headers])).not.toContain(SECRET);
      }
      // Only the hint is kept.
      const after = await call({ ...route, method: "GET", body: undefined });
      expect(await after.response.text()).toContain(`"key_hint":"${SECRET.slice(-4)}"`);
      expect(written.join("\n")).not.toContain(SECRET);
      expect(JSON.stringify(hosted.api.state.settings)).not.toContain(SECRET);
    },
  );

  it("is never written by the route sources", async () => {
    const { readFileSync } = await import("node:fs");
    const files = [
      "lib/settings/bff.ts",
      "app/api/billing/credits/route.ts",
      "app/api/billing/checkout/route.ts",
      "app/api/billing/credit-packs/checkout/route.ts",
      "app/api/billing/portal/route.ts",
      "app/api/projects/[id]/providers/byo-key/route.ts",
      "app/api/analytics/byok/route.ts",
      "app/api/analytics/byok/use-managed-default/route.ts",
    ];
    for (const file of files) {
      expect(readFileSync(file, "utf8"), file).not.toMatch(/console\.|process\.std(out|err)/);
    }
  });
});

describe("the role the screens use", () => {
  it.each([
    ["olivia", "owner"],
    ["adam", "admin"],
    ["bill", "billing"],
    ["alice", "operator"],
    ["vera", "viewer"],
  ])("%s is reported as %s from the session", async (user, role) => {
    await signIn(user);
    const { GET } = await import("@/app/api/settings/access/route");
    const response = await GET();
    expect(await response.json()).toEqual({ role });
    expect(response.headers.get("Cache-Control")).toBe("no-store");
    expect(apiCalls()).toHaveLength(0);
  });

  it("is not reported without a session", async () => {
    await signedOut();
    const { GET } = await import("@/app/api/settings/access/route");
    expect((await GET()).status).toBe(401);
  });
});

describe("self-host", () => {
  it("has none of these routes", async () => {
    const restore = stubSelfHost(hosted);
    try {
      for (const route of ALL) {
        const { response } = await call(route);
        expect(response.status).toBe(404);
      }
      const { GET } = await import("@/app/api/settings/access/route");
      expect((await GET()).status).toBe(404);
      expect(apiCalls()).toHaveLength(0);
    } finally {
      restore();
    }
  });
});
