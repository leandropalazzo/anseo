// Local stand-in for the parts of WorkOS AuthKit and Cloudflare Turnstile that
// apps/web calls (Story 66.2). Test-only: it binds to loopback, generates its
// signing key at start-up and holds nothing after it stops.

import { createHash, generateKeyPairSync, randomUUID, sign } from "node:crypto";
import { createServer } from "node:http";

const b64 = (value) => Buffer.from(value).toString("base64url");
const nowSeconds = () => Math.floor(Date.now() / 1000);

export const DEFAULT_USERS = {
  alice: {
    id: "user_test_alice",
    email: "alice@example.test",
    memberships: [{ organizationId: "org_test_a", name: "Org A", role: "operator" }],
  },
  bob: {
    id: "user_test_bob",
    email: "bob@example.test",
    memberships: [{ organizationId: "org_test_b", name: "Org B", role: "viewer" }],
  },
  multi: {
    id: "user_test_multi",
    email: "multi@example.test",
    memberships: [
      { organizationId: "org_test_a", name: "Org A", role: "operator" },
      { organizationId: "org_test_b", name: "Org B", role: "viewer" },
    ],
  },
  // Tokens that expire almost at once. Not listed on the sign-in page.
  brief: {
    id: "user_test_brief",
    email: "brief@example.test",
    memberships: [{ organizationId: "org_test_a", name: "Org A", role: "operator" }],
    accessTtl: 3,
    hidden: true,
  },
  // Story 66.7: the roles the settings screens distinguish, in Org A (Agency
  // plan in the fake API), and an owner in Org C (Free plan).
  olivia: {
    id: "user_test_olivia",
    email: "olivia@example.test",
    memberships: [{ organizationId: "org_test_a", name: "Org A", role: "owner" }],
  },
  adam: {
    id: "user_test_adam",
    email: "adam@example.test",
    memberships: [{ organizationId: "org_test_a", name: "Org A", role: "admin" }],
  },
  bill: {
    id: "user_test_bill",
    email: "bill@example.test",
    memberships: [{ organizationId: "org_test_a", name: "Org A", role: "billing" }],
  },
  vera: {
    id: "user_test_vera",
    email: "vera@example.test",
    memberships: [{ organizationId: "org_test_a", name: "Org A", role: "viewer" }],
  },
  pat: {
    id: "user_test_pat",
    email: "pat@example.test",
    memberships: [{ organizationId: "org_test_c", name: "Org C", role: "owner" }],
  },
  stranger: {
    id: "user_test_stranger",
    email: "stranger@example.test",
    memberships: [{ organizationId: "org_test_unknown", name: "Unknown", role: "operator" }],
  },
};

export async function startMockWorkOs({
  port = 0,
  clientId = "client_test",
  users = DEFAULT_USERS,
  /** The host Siteverify says the widget was solved on. */
  appHostname = "127.0.0.1",
} = {}) {
  const { publicKey, privateKey } = generateKeyPairSync("rsa", { modulusLength: 2048 });
  const jwk = { ...publicKey.export({ format: "jwk" }), kid: "test-key", alg: "RS256", use: "sig" };

  const codes = new Map();
  const refreshTokens = new Map();
  const spentTurnstile = new Set();
  const state = {
    /** Refuse every refresh grant. */
    failRefresh: false,
    /** Every request seen, without credentials.
     * @type {{method: string, path: string, query: string}[]} */
    log: [],
  };
  let issuer = "";

  const findUser = (id) => Object.values(users).find((user) => user.id === id);

  function accessToken(user, membership, sid, { ttl = 300 } = {}) {
    const iat = nowSeconds();
    const header = b64(JSON.stringify({ alg: "RS256", typ: "JWT", kid: "test-key" }));
    const claims = b64(
      JSON.stringify({
        iss: issuer,
        sub: user.id,
        client_id: clientId,
        sid,
        jti: randomUUID(),
        iat,
        auth_time: iat,
        exp: iat + ttl,
        ...(membership ? { org_id: membership.organizationId, role: membership.role } : {}),
      }),
    );
    const signature = sign("RSA-SHA256", Buffer.from(`${header}.${claims}`), privateKey);
    return `${header}.${claims}.${b64(signature)}`;
  }

  function userObject(user) {
    const at = new Date().toISOString();
    return {
      object: "user",
      id: user.id,
      email: user.email,
      email_verified: true,
      first_name: null,
      last_name: null,
      profile_picture_url: null,
      last_sign_in_at: at,
      locale: null,
      external_id: null,
      metadata: {},
      created_at: at,
      updated_at: at,
    };
  }

  /** A session as `POST /user_management/authenticate` returns it. */
  function session(user, membership, { sid = `session_${randomUUID()}`, ttl = user.accessTtl } = {}) {
    const refreshToken = `rt_${randomUUID()}`;
    refreshTokens.set(refreshToken, { userId: user.id, organizationId: membership?.organizationId, sid });
    return {
      user: userObject(user),
      organization_id: membership?.organizationId,
      access_token: accessToken(user, membership, sid, { ttl }),
      refresh_token: refreshToken,
    };
  }

  const send = (res, status, body, headers = {}) => {
    res.writeHead(status, { "Content-Type": "application/json", "Cache-Control": "no-store", ...headers });
    res.end(body === undefined ? "" : JSON.stringify(body));
  };

  const readBody = async (req) => {
    const chunks = [];
    for await (const chunk of req) chunks.push(chunk);
    const text = Buffer.concat(chunks).toString("utf8");
    if ((req.headers["content-type"] ?? "").includes("json")) return JSON.parse(text || "{}");
    return Object.fromEntries(new URLSearchParams(text));
  };

  function approve(res, params, user) {
    const organizationId = params.get("organization_id");
    const membership =
      user.memberships.find((m) => m.organizationId === organizationId) ??
      // Like AuthKit, a single membership is selected implicitly.
      (user.memberships.length === 1 ? user.memberships[0] : undefined);
    const code = `code_${randomUUID()}`;
    codes.set(code, {
      userId: user.id,
      organizationId: membership?.organizationId,
      challenge: params.get("code_challenge"),
    });
    const target = new URL(params.get("redirect_uri"));
    target.searchParams.set("code", code);
    if (params.get("state")) target.searchParams.set("state", params.get("state"));
    res.writeHead(302, { Location: target.toString() });
    res.end();
  }

  /** The stand-in for the hosted sign-in page: one link per test user. */
  function signInPage(res, params) {
    const links = Object.keys(users)
      .filter((key) => !users[key].hidden)
      .map((key) => {
        const next = new URLSearchParams(params);
        next.set("test_user", key);
        return `<li><a href="/user_management/authorize?${next.toString().replace(/&/g, "&amp;")}">Continue as ${key}</a></li>`;
      })
      .join("");
    res.writeHead(200, { "Content-Type": "text/html; charset=utf-8" });
    res.end(
      `<!doctype html><html lang="en"><head><meta name="viewport" content="width=device-width"><title>Mock sign-in</title>` +
        `<style>:root{color-scheme:light dark}body{font-family:system-ui;margin:48px auto;max-width:320px;padding:0 16px}</style></head>` +
        `<body><main><h1>Mock AuthKit ${params.get("screen_hint") === "sign-up" ? "sign-up" : "sign-in"}</h1><ul>${links}</ul></main></body></html>`,
    );
  }

  const server = createServer(async (req, res) => {
    const url = new URL(req.url, issuer);
    state.log.push({ method: req.method, path: url.pathname, query: url.search });
    try {
      if (url.pathname === "/healthz") return send(res, 200, { ok: true });
      if (url.pathname === `/sso/jwks/${clientId}`) return send(res, 200, { keys: [jwk] });

      if (url.pathname === "/user_management/authorize") {
        const chosen = users[url.searchParams.get("test_user")];
        return chosen ? approve(res, url.searchParams, chosen) : signInPage(res, url.searchParams);
      }

      if (url.pathname === "/user_management/authenticate" && req.method === "POST") {
        const body = await readBody(req);
        const refused = () => send(res, 400, { error: "invalid_grant", error_description: "refused" });
        if (body.grant_type === "authorization_code") {
          const grant = codes.get(body.code);
          codes.delete(body.code);
          if (!grant) return refused();
          const challenge = createHash("sha256").update(body.code_verifier ?? "").digest("base64url");
          if (grant.challenge && grant.challenge !== challenge) return refused();
          const user = findUser(grant.userId);
          return send(res, 200, session(user, user.memberships.find((m) => m.organizationId === grant.organizationId)));
        }
        if (body.grant_type === "refresh_token") {
          const grant = refreshTokens.get(body.refresh_token);
          // Refresh tokens are single use, as in WorkOS.
          refreshTokens.delete(body.refresh_token);
          if (!grant || state.failRefresh) return refused();
          const user = findUser(grant.userId);
          return send(
            res,
            200,
            session(user, user.memberships.find((m) => m.organizationId === grant.organizationId), { sid: grant.sid }),
          );
        }
        return refused();
      }

      if (url.pathname === "/user_management/sessions/logout") {
        for (const [token, grant] of refreshTokens) {
          if (grant.sid === url.searchParams.get("session_id")) refreshTokens.delete(token);
        }
        res.writeHead(302, { Location: url.searchParams.get("return_to") ?? "/" });
        return res.end();
      }

      if (url.pathname === "/user_management/organization_memberships") {
        const user = findUser(url.searchParams.get("user_id"));
        const at = new Date().toISOString();
        return send(res, 200, {
          object: "list",
          data: (user?.memberships ?? []).map((membership) => ({
            object: "organization_membership",
            id: `om_${user.id}_${membership.organizationId}`,
            user_id: user.id,
            organization_id: membership.organizationId,
            organization_name: membership.name,
            status: "active",
            role: { slug: membership.role },
            created_at: at,
            updated_at: at,
          })),
          list_metadata: { before: null, after: null },
        });
      }

      if (url.pathname === "/turnstile/siteverify" && req.method === "POST") {
        // Tokens: `valid-*` passes once; anything else (including `expired-*`) is refused.
        const { secret, response } = await readBody(req);
        const refuse = (code) => send(res, 200, { success: false, "error-codes": [code] });
        if (!secret) return refuse("missing-input-secret");
        if (!response?.startsWith("valid-")) {
          return refuse(response?.startsWith("expired-") ? "timeout-or-duplicate" : "invalid-input-response");
        }
        if (spentTurnstile.has(response)) return refuse("timeout-or-duplicate");
        spentTurnstile.add(response);
        // `valid-elsewhere-*` and `valid-noaction-*` solve on the wrong site or widget.
        return send(res, 200, {
          success: true,
          hostname: response.startsWith("valid-elsewhere-") ? "evil.example" : appHostname,
          ...(response.startsWith("valid-noaction-") ? {} : { action: "signup" }),
        });
      }

      return send(res, 404, { error: "not_found" });
    } catch (error) {
      return send(res, 500, { error: String(error?.message ?? error) });
    }
  });

  await new Promise((resolve) => server.listen(port, "127.0.0.1", resolve));
  const actualPort = server.address().port;
  issuer = `http://127.0.0.1:${actualPort}`;

  return {
    url: issuer,
    port: actualPort,
    issuer,
    clientId,
    users,
    state,
    jwksUrl: `${issuer}/sso/jwks/${clientId}`,
    session: (key, options = {}) => {
      const user = users[key];
      const membership = options.organizationId
        ? user.memberships.find((m) => m.organizationId === options.organizationId)
        : user.memberships[0];
      return session(user, membership, options);
    },
    close: () =>
      new Promise((resolve) => {
        server.closeAllConnections();
        server.close(resolve);
      }),
  };
}
