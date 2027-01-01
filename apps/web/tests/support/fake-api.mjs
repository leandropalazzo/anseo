// A loopback stand-in for the hosted API's authentication and project scoping
// (Story 66.2 tests). It answers the way Story 70.3 does for the cases apps/web
// branches on. The real rules are exercised by the real-API end-to-end test.

import { createServer } from "node:http";

export const ORG_PROJECTS = {
  org_test_a: ["alpha-brand", "alpha-second"],
  org_test_b: ["beta-brand"],
};

const KNOWN_USERS = new Set(["user_test_alice", "user_test_bob", "user_test_multi", "user_test_brief"]);
const PROVISIONED_ORGS = new Map();

export function claimsOf(authorization) {
  const token = /^Bearer (.+)$/.exec(authorization ?? "")?.[1];
  if (!token) return null;
  try {
    return JSON.parse(Buffer.from(token.split(".")[1], "base64url").toString("utf8"));
  } catch {
    return null;
  }
}

/**
 * @typedef {{method: string, path: string, search: string, headers: Record<string, string | undefined>, body: string}} Recorded
 * @typedef {{status: number, body?: unknown, headers?: Record<string, string>}} Override
 */

/**
 * `brand` replaces the brand the data mock tracks (it uses the product's own
 * name) in what it serves, so the hosted screens and screenshots show a
 * customer brand that cannot be mistaken for the product.
 */
export async function startFakeApi({ port = 0, upstream, brand } = {}) {
  const state = {
    /** @type {Recorded[]} */
    requests: [],
    /** @type {null | ((request: Recorded) => Override | null)} */
    override: null,
  };

  const server = createServer(async (req, res) => {
    const url = new URL(req.url, "http://fake.invalid");
    const chunks = [];
    for await (const chunk of req) chunks.push(chunk);
    const body = Buffer.concat(chunks).toString("utf8");
    const record = { method: req.method, path: url.pathname, search: url.search, headers: req.headers, body };

    const send = (status, payload, headers = {}) => {
      res.writeHead(status, { "Content-Type": "application/json", ...headers });
      res.end(JSON.stringify(payload));
    };

    if (url.pathname === "/healthz") return send(200, { ok: true });
    state.requests.push(record);

    const overridden = state.override?.(record);
    if (overridden) return send(overridden.status, overridden.body ?? {}, overridden.headers);

    if (url.pathname === "/v1/workspaces" && req.method === "POST") {
      const claims = claimsOf(req.headers.authorization);
      if (!claims || claims.exp * 1000 < Date.now() || req.headers["x-anseo-api-key"]) {
        return send(401, { error: "auth_invalid" });
      }
      let payload = {};
      try { payload = body ? JSON.parse(body) : {}; } catch { return send(400, { error: "invalid_request" }); }
      if (!payload.turnstile_token || payload.turnstile_token === "invalid") {
        return send(403, { error: "challenge_failed" });
      }
      KNOWN_USERS.add(claims.sub);
      PROVISIONED_ORGS.set(claims.sub, "org_test_a");
      return send(201, {
        org_id: "00000000-0000-0000-0000-000000000001",
        organization_slug: "new-workspace",
        role: "owner",
        workos_organization_id: "org_test_a",
        session_refresh_required: false,
      });
    }

    const shared = url.pathname.startsWith("/v1/shared/");
    if (!shared) {
      const claims = claimsOf(req.headers.authorization);
      const expired = !claims || claims.exp * 1000 < Date.now();
      if (expired) return send(401, { error: "auth_invalid" });
      if (!KNOWN_USERS.has(claims.sub)) return send(401, { error: "identity_unmapped" });
      const effectiveOrg = PROVISIONED_ORGS.get(claims.sub) ?? claims.org_id;
      if (!effectiveOrg) return send(409, { error: "organization_selection_required" });
      const projects = ORG_PROJECTS[effectiveOrg];
      if (!projects) return send(401, { error: "identity_unmapped" });
      if (claims.role === "billing") return send(403, { error: "auth_forbidden" });
      const selected = req.headers["x-anseo-project"];
      if (selected && !projects.includes(decodeURIComponent(selected))) {
        return send(403, { error: "auth_forbidden" });
      }
      if (url.pathname === "/v1/projects" && req.method === "GET") {
        return send(200, { projects: projects.map((name) => ({ name })) });
      }
    }

    if (upstream) {
      const answer = await fetch(`${upstream}${url.pathname}${url.search}`, {
        method: req.method,
        headers: { "Content-Type": req.headers["content-type"] ?? "application/json" },
        body: ["GET", "HEAD"].includes(req.method) ? undefined : body,
      });
      res.writeHead(answer.status, { "Content-Type": answer.headers.get("content-type") ?? "application/json" });
      const payload = Buffer.from(await answer.arrayBuffer());
      if (!brand) return res.end(payload);
      return res.end(payload.toString("utf8").replaceAll("Anseo", brand));
    }

    return send(200, {
      ok: true,
      org: claimsOf(req.headers.authorization)?.org_id ?? null,
      project: req.headers["x-anseo-project"] ?? null,
    });
  });

  await new Promise((resolve) => server.listen(port, "127.0.0.1", resolve));
  const actualPort = server.address().port;

  return {
    url: `http://127.0.0.1:${actualPort}`,
    state,
    close: () =>
      new Promise((resolve) => {
        server.closeAllConnections();
        server.close(resolve);
      }),
  };
}
