// The fake hosted API's billing, project provider key and analytics model key
// routes (Story 66.7 tests). It answers the way the API does for the cases the
// settings screens branch on: role capability first, then plan, then input.
// Nothing here talks to Stripe or a model provider, and a submitted secret is
// reduced to its last four characters at once.

import { createHash, randomUUID } from "node:crypto";

/** The rows of crates/authz/src/matrix.rs these routes consult. */
const CAPABILITIES = {
  owner: ["billing.read", "billing.update", "billing.portal", "key.list", "key.create", "key.revoke", "org.update"],
  admin: ["billing.read", "key.list", "key.create", "key.revoke", "org.update"],
  billing: ["billing.read", "billing.update", "billing.portal"],
  operator: ["key.list", "key.create", "key.revoke"],
  viewer: ["key.list"],
};

const BYOK_PLANS = new Set(["agency", "enterprise"]);
const CHECKOUT_PLANS = new Set(["starter", "pro", "agency"]);
const ALL_PLANS = new Set(["free", "starter", "pro", "agency", "enterprise"]);
const PACKS = new Set(["boost_750", "growth_2400", "agency_6800"]);
const PROVIDERS = new Set(["openai", "anthropic", "gemini", "perplexity", "grok", "mistral", "openrouter"]);

/** Stand-ins for Stripe-hosted pages. `.test` never resolves. */
export const CHECKOUT_HOST = "https://checkout.stripe.test";
export const PORTAL_HOST = "https://billing.stripe.test";

export const DEFAULT_PLANS = { org_test_a: "agency", org_test_b: "starter", org_test_c: "free" };

/** Monthly and top-up quarter-credits per plan. Test figures, not prices. */
const BALANCES = {
  free: [100, 0],
  starter: [3_210, 0],
  pro: [15_001, 3_000],
  agency: [48_000, 9_600],
  enterprise: [200_000, 0],
};

// A project id is 16 bytes with two spellings, as in the API. The project list
// writes it as a ULID (`ProjectView.project_id`, apps/api/src/routes/projects.rs).
// The provider-key routes read it from the path as a UUID only (`Path<Uuid>`,
// apps/api/src/routes/providers.rs). The two functions below are written apart
// from the dashboard's own conversion (lib/settings/project-id.ts) on purpose.

/** The 16 bytes of a project's id, as 32 hex digits. Stable for a name. */
function projectHex(name) {
  // The leading bytes are a 2026 timestamp, as in an id the API would mint.
  return `019a${createHash("sha256").update(`project:${name}`).digest("hex").slice(4, 32)}`;
}

/** The id as `/v1/projects/:project_id/providers/byo-key` reads it: a UUID. */
export function projectUuidOf(name) {
  const hex = projectHex(name);
  return `${hex.slice(0, 8)}-${hex.slice(8, 12)}-${hex.slice(12, 16)}-${hex.slice(16, 20)}-${hex.slice(20)}`;
}

const CROCKFORD = "0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/** The id as `GET /v1/projects` lists it: a ULID, 26 characters. */
export function projectIdOf(name) {
  // 128 bits, with two zero bits in front to fill 26 groups of five.
  let bits = "00";
  for (const digit of projectHex(name)) bits += Number.parseInt(digit, 16).toString(2).padStart(4, "0");
  let text = "";
  for (let at = 0; at < bits.length; at += 5) text += CROCKFORD[Number.parseInt(bits.slice(at, at + 5), 2)];
  return text;
}

const UUID_TEXT = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
/** What the `ulid` crate reads: 26 characters of its alphabet, either case. */
const ULID_TEXT = /^[0-9A-HJKMNP-TV-Za-hjkmnp-tv-z]{26}$/;

export function createSettingsState() {
  return {
    /** Organization id to plan. Change it to exercise another plan. */
    plans: { ...DEFAULT_PLANS },
    /** Organization id to stored provider-key metadata. No key material. */
    providerKeys: {},
    /** Organization id to analytics endpoint metadata. No key material. */
    analytics: {},
  };
}

export function resetSettingsState(state) {
  Object.assign(state, createSettingsState());
}

const refuse = (status, error, message) => ({ status, body: { error, message } });
const forbidden = () => ({ status: 403, body: { error: "auth_forbidden" } });
const byokPlan = () =>
  refuse(403, "byok_requires_agency_or_enterprise", "Bring-Your-Own-Key requires an Agency or Enterprise plan");

function parse(body) {
  try {
    const value = JSON.parse(body || "null");
    return value && typeof value === "object" && !Array.isArray(value) ? value : null;
  } catch {
    return null;
  }
}

const onlyKeys = (value, allowed) => Object.keys(value).every((key) => allowed.includes(key));

/** 8 to 4096 printable ASCII characters without whitespace, as the vault requires. */
const validSecret = (value) => typeof value === "string" && /^[\x21-\x7e]{8,4096}$/.test(value);

/**
 * @param {{method: string, path: string, search: string, body: string}} request
 * @param {{org_id: string, role?: string}} claims
 * @param {string[]} projects the organization's project names
 * @param {ReturnType<typeof createSettingsState>} state
 * @returns {{status: number, body?: unknown, text?: string} | null} `null` when the route is not one of
 *   these; `text` is a plain-text body, where the API does not answer in JSON
 */
export function handleSettings(request, claims, projects, state) {
  const { method, path } = request;
  const org = claims.org_id;
  const can = (capability) => (CAPABILITIES[claims.role] ?? []).includes(capability);
  const plan = state.plans[org] ?? "free";

  // ---- billing ---------------------------------------------------------------
  if (path === "/v1/billing/credits" && method === "GET") {
    if (!can("billing.read")) return refuse(403, "auth_forbidden", "billing access is not permitted");
    const [monthly, topup] = BALANCES[plan] ?? [0, 0];
    return {
      status: 200,
      body: {
        monthly_remaining_qcr: monthly,
        topup_remaining_qcr: topup,
        total_remaining_qcr: monthly + topup,
        monthly_remaining_credits: monthly / 4,
        topup_remaining_credits: topup / 4,
        total_remaining_credits: (monthly + topup) / 4,
        monthly_reset_at: "2027-01-15T00:00:00Z",
        plan,
        byok_enabled: BYOK_PLANS.has(plan),
        byo_multiplier: null,
        auto_topup_sku: null,
      },
    };
  }
  if (path === "/v1/billing/checkout" && method === "POST") {
    if (!can("billing.update")) return refuse(403, "auth_forbidden", "billing access is not permitted");
    const body = parse(request.body);
    if (!body || !onlyKeys(body, ["plan", "interval", "success_url", "cancel_url"])) {
      return refuse(422, "invalid_request", "malformed checkout request");
    }
    if (!ALL_PLANS.has(body.plan)) return refuse(422, "invalid_request", `unknown plan: ${body.plan}`);
    if (body.interval !== "month" && body.interval !== "year") {
      return refuse(422, "invalid_request", `unknown interval: ${body.interval}`);
    }
    if (plan !== "free") {
      return refuse(409, "subscription_exists", "this org already has an active subscription; use the billing portal to change plans");
    }
    if (body.interval === "year") {
      return refuse(503, "annual_checkout_disabled", "annual checkout is not currently available");
    }
    if (typeof body.success_url !== "string" || typeof body.cancel_url !== "string") {
      return refuse(400, "invalid_redirect_url", "missing redirect url");
    }
    if (!CHECKOUT_PLANS.has(body.plan)) {
      return refuse(422, "plan_not_supported", `plan ${body.plan} is not available for checkout`);
    }
    return { status: 200, body: { checkout_url: `${CHECKOUT_HOST}/c/pay/cs_test_plan_${body.plan}_${body.interval}` } };
  }
  if (path === "/v1/billing/credit-packs/checkout" && method === "POST") {
    const body = parse(request.body);
    if (!body || !onlyKeys(body, ["pack_sku", "auto_topup"])) {
      return refuse(422, "invalid_request", "malformed credit pack request");
    }
    if (!PACKS.has(body.pack_sku)) return refuse(422, "invalid_request", `unknown SKU: ${body.pack_sku}`);
    if (!can("billing.update")) return refuse(403, "auth_forbidden", "billing access is not permitted");
    return { status: 200, body: { checkout_url: `${CHECKOUT_HOST}/c/pay/cs_test_pack_${body.pack_sku}` } };
  }
  if (path === "/v1/billing/portal" && method === "POST") {
    if (!can("billing.portal")) return refuse(403, "auth_forbidden", "billing access is not permitted");
    if (plan === "free") {
      return refuse(409, "stripe_customer_not_found", "no Stripe customer associated with this org; complete a checkout first");
    }
    return { status: 200, body: { portal_url: `${PORTAL_HOST}/p/session/test_${org}` } };
  }

  // ---- project provider keys ---------------------------------------------------
  const byoKey = /^\/v1\/projects\/([^/]+)\/providers\/byo-key$/.exec(path);
  if (byoKey && ["GET", "POST", "DELETE"].includes(method)) {
    const capability = { GET: "key.list", POST: "key.create", DELETE: "key.revoke" }[method];
    if (!can(capability)) return forbidden();
    // The API's order. Its sign-in layer reads the path id in either spelling
    // (`parse_project`, apps/api/src/middleware/workos_auth.rs) and answers 404
    // for an id that is neither, or is not this organization's.
    const raw = byoKey[1];
    const named = projects.find(
      (name) => projectUuidOf(name) === raw.toLowerCase() || projectIdOf(name) === raw.toUpperCase(),
    );
    if ((!UUID_TEXT.test(raw) && !ULID_TEXT.test(raw)) || named === undefined) {
      return refuse(404, "project_not_found", "no project resolved for this request");
    }
    // Then the handler reads the path as `Path<Uuid>`. A ULID fails there, and
    // axum 0.7 answers 400 in plain text (`FailedToDeserializePathParams`),
    // before the handler body runs. The status and the content type are the
    // API's; the wording after "Invalid URL:" is not copied from it.
    if (!UUID_TEXT.test(raw)) {
      return { status: 400, text: `Invalid URL: \`${raw}\` is not a UUID` };
    }
    // Only storing a key needs the plan. Listing and removing work on every plan.
    if (method === "POST" && !BYOK_PLANS.has(plan)) return byokPlan();
    // Stored and returned as the API writes a `Uuid`: lower case, hyphenated.
    const projectId = projectUuidOf(named);
    const stored = (state.providerKeys[org] ??= []);
    const scoped = (scope) => {
      if (scope === undefined || scope === null || scope === "project") return { projectId };
      if (scope === "organization") return can("org.update") ? { projectId: null } : { refused: forbidden() };
      return { refused: refuse(400, "invalid_scope", `unknown scope \`${scope}\`; must be \`project\` or \`organization\``) };
    };

    if (method === "GET") {
      return {
        status: 200,
        body: {
          keys: stored.filter((key) => key.project_id === projectId || key.project_id === null),
          // Present only when the plan does not include own keys.
          ...(BYOK_PLANS.has(plan) ? {} : { usable_on_plan: false }),
        },
      };
    }
    if (method === "POST") {
      const body = parse(request.body);
      if (!body || !onlyKeys(body, ["provider", "api_key", "scope"]) || typeof body.provider !== "string") {
        return refuse(422, "invalid_request", "malformed key request");
      }
      const target = scoped(body.scope);
      if (target.refused) return target.refused;
      if (!PROVIDERS.has(body.provider)) return refuse(400, "validation_failed", `unknown provider: ${body.provider}`);
      if (!validSecret(body.api_key)) {
        return refuse(400, "validation_failed", "key must be 8–4096 printable ASCII without whitespace");
      }
      const now = new Date().toISOString();
      const existing = stored.find((key) => key.provider === body.provider && key.project_id === target.projectId);
      const hint = body.api_key.slice(-4);
      if (existing) {
        Object.assign(existing, { key_hint: hint, updated_at: now });
        return { status: 200, body: existing };
      }
      const created = {
        id: randomUUID(),
        provider: body.provider,
        project_id: target.projectId,
        key_hint: hint,
        created_at: now,
        updated_at: now,
      };
      stored.push(created);
      return { status: 201, body: created };
    }
    const query = new URLSearchParams(request.search);
    const target = scoped(query.get("scope"));
    if (target.refused) return target.refused;
    const at = stored.findIndex(
      (key) => key.provider === query.get("provider") && key.project_id === target.projectId,
    );
    if (at < 0) return refuse(404, "key_not_found", "no BYO key found for the given provider");
    stored.splice(at, 1);
    return { status: 204 };
  }

  // ---- analytics model keys ------------------------------------------------------
  const analytics = path.replace(/^\/api\/v1\//, "/v1/");
  if (analytics === "/v1/analytics/byok" && ["GET", "POST", "DELETE"].includes(method)) {
    const capability = { GET: "key.list", POST: "key.create", DELETE: "key.revoke" }[method];
    // A change also needs `org.update`, as the API's `byok_gate` does. The read
    // does not (`byok_read_gate`; the callers here are users, never API keys).
    if (!can(capability) || (method !== "GET" && !can("org.update"))) return forbidden();
    if (!BYOK_PLANS.has(plan)) return byokPlan();
    const current = state.analytics[org];
    const metadata = () => (state.analytics[org] ? { configured: true, ...state.analytics[org] } : { configured: false });

    if (method === "GET") return { status: 200, body: metadata() };
    if (method === "DELETE") {
      if (!current) return refuse(404, "byok_not_configured", "no analytics endpoint is configured");
      delete state.analytics[org];
      return { status: 204 };
    }
    const body = parse(request.body);
    if (
      !body ||
      !onlyKeys(body, ["base_url", "api_key", "model"]) ||
      typeof body.base_url !== "string" ||
      typeof body.api_key !== "string" ||
      typeof body.model !== "string"
    ) {
      return refuse(400, "invalid_request", 'expected {"base_url", "api_key", "model"}');
    }
    const model = body.model.trim();
    if (!/^[\x21-\x7e]{1,200}$/.test(model)) {
      return refuse(400, "validation_failed", "model must be 1 to 200 printable characters");
    }
    if (!/^https:\/\/[^/?#@\s]+\/(?:.+\/)?v1\/?$/.test(body.base_url)) {
      return refuse(400, "invalid_endpoint", "the endpoint must be an https URL ending in /v1");
    }
    if (!validSecret(body.api_key)) {
      return refuse(400, "validation_failed", "key must be 8–4096 printable ASCII without whitespace");
    }
    state.analytics[org] = {
      base_url: body.base_url.replace(/\/+$/, ""),
      model,
      key_hint: body.api_key.slice(-4),
      use_managed_default: false,
      updated_at: new Date().toISOString(),
    };
    return { status: 200, body: metadata() };
  }
  if (analytics === "/v1/analytics/byok/use-managed-default" && method === "POST") {
    // Not plan-gated, so a downgraded organization can switch back.
    if (!can("org.update") || !can("key.revoke")) return forbidden();
    if (!state.analytics[org]) return refuse(404, "byok_not_configured", "no analytics endpoint is configured");
    state.analytics[org].use_managed_default = true;
    return { status: 200, body: { use_managed_default: true } };
  }

  return null;
}
