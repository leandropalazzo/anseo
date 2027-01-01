// The real-API end-to-end stack (Story 66.2): an `anseo-api` built with
// `--features workos`, verifying tokens against the mock WorkOS server's JWKS,
// over a seeded database, with `next dev` in hosted mode in front.
//
// Needs `DATABASE_URL` (migrated and disposable). `ANSEO_API_BIN` defaults to
// the debug binary in `CARGO_TARGET_DIR`; `PSQL` defaults to `psql` on PATH.

import { execFileSync } from "node:child_process";
import { createHash, randomBytes } from "node:crypto";
import { mkdtempSync, readFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";

import { startMockWorkOs } from "./mock-workos.mjs";
import { run, stopOnExit } from "./process-group.mjs";
import { PROJECTS, promptName, REAL_USERS } from "./real-fixtures.mjs";

const APP_PORT = Number(process.env.REAL_APP_PORT ?? 3200);
// The mock WorkOS server and the API follow the dashboard's port unless a
// checkout that shares the machine names its own.
const WORKOS_PORT = Number(process.env.REAL_WORKOS_PORT ?? APP_PORT + 1);
const API_PORT = Number(process.env.REAL_API_PORT ?? APP_PORT + 2);
for (const [name, port] of Object.entries({ REAL_APP_PORT: APP_PORT, REAL_WORKOS_PORT: WORKOS_PORT, REAL_API_PORT: API_PORT })) {
  if (!Number.isInteger(port) || port < 1 || port > 65535) throw new Error(`${name} is not a port`);
}

const databaseUrl = process.env.DATABASE_URL;
if (!databaseUrl) throw new Error("DATABASE_URL must name a migrated, disposable database");
const apiBin =
  process.env.ANSEO_API_BIN ??
  (process.env.CARGO_TARGET_DIR && path.join(process.env.CARGO_TARGET_DIR, "debug", "anseo-api"));
if (!apiBin) throw new Error("set ANSEO_API_BIN to an anseo-api built with --features workos");

/**
 * The fixed text the API hashes ahead of a brand name. It is a stored-ID input
 * that predates the rename, so it is spelled only in the Rust compatibility
 * module; this reads it from there, which also keeps the seed in step with the
 * API under test.
 */
function projectIdNamespace() {
  const source = readFileSync(
    path.resolve(import.meta.dirname, "../../../../crates/core/src/legacy_compat.rs"),
    "utf8",
  );
  const found = /fn project_id_input\(brand_name: &str\) -> String \{\s*format!\("([^"{}]+)\{\}", brand_name\.trim\(\)\.to_lowercase\(\)\)/.exec(
    source,
  );
  if (!found) {
    throw new Error("project_id_input in crates/core/src/legacy_compat.rs has changed; update real-stack.mjs");
  }
  return found[1];
}

const PROJECT_ID_NAMESPACE = projectIdNamespace();

/** The id the API derives from a brand name (`anseo_core::project_id_for_name`). */
function projectId(name) {
  const hex = createHash("sha256")
    .update(`${PROJECT_ID_NAMESPACE}${name.trim().toLowerCase()}`)
    .digest("hex")
    .slice(0, 32);
  return `${hex.slice(0, 8)}-${hex.slice(8, 12)}-${hex.slice(12, 16)}-${hex.slice(16, 20)}-${hex.slice(20)}`;
}

/** Every value here is a constant from the fixtures. */
function seed() {
  const sql = [];
  const orgId = (slug) => `(SELECT id FROM organizations WHERE workos_org_id = '${slug}')`;
  for (const [org, projects] of Object.entries(PROJECTS)) {
    const slug = org.replaceAll("_", "-");
    sql.push(`INSERT INTO organizations (slug, name, workos_org_id) VALUES ('${slug}', '${slug}', '${org}');`);
    for (const project of projects) {
      sql.push(
        `INSERT INTO projects (id, name, org_id) VALUES ('${projectId(project)}', '${project}', ${orgId(org)});`,
        `INSERT INTO prompts (id, project_id, name, text, org_id) VALUES ` +
          `(gen_random_uuid(), '${projectId(project)}', '${promptName(project)}', 'seeded', ${orgId(org)});`,
      );
    }
  }
  // Story 66.7: Org A is on the Agency plan, which may use its own provider keys.
  // Org B has no entitlement row, which the API reads as the Free plan.
  sql.push(
    `INSERT INTO org_entitlements (org_id, plan, seat_count) VALUES (${orgId("org_real_a")}, 'agency', 5) ` +
      `ON CONFLICT (org_id) DO UPDATE SET plan = 'agency';`,
  );
  for (const user of Object.values(REAL_USERS)) {
    if (user.unmapped) continue;
    sql.push(`INSERT INTO operators (login, workos_user_id) VALUES ('${user.id}', '${user.id}');`);
    if (user.unknownOrganization) continue;
    const operator = `(SELECT id FROM operators WHERE workos_user_id = '${user.id}')`;
    for (const membership of user.memberships) {
      sql.push(
        `INSERT INTO operator_org_roles (operator_id, org_id, role) VALUES ` +
          `(${operator}, ${orgId(membership.organizationId)}, '${membership.role}'::org_role);`,
      );
      for (const project of membership.grants ?? []) {
        sql.push(
          `INSERT INTO brand_grants (operator_id, project_id, org_id) VALUES ` +
            `(${operator}, '${projectId(project)}', ${orgId(membership.organizationId)});`,
        );
      }
    }
  }
  execFileSync(process.env.PSQL ?? "psql", [databaseUrl, "-q", "-v", "ON_ERROR_STOP=1", "-c", sql.join("\n")], {
    stdio: "inherit",
  });
}

stopOnExit();
seed();

const workos = await startMockWorkOs({ appHostname: "localhost", port: WORKOS_PORT, users: REAL_USERS });
const apiUrl = `http://127.0.0.1:${API_PORT}`;
// An empty working directory, so no `anseo.yaml` or `.env` is picked up.
const workdir = mkdtempSync(path.join(tmpdir(), "anseo-real-api-"));
process.chdir(workdir);
run(apiBin, [], {
  ANSEO_API_BIND: `127.0.0.1:${API_PORT}`,
  ANSEO_AUTH_PROVIDER: "workos",
  // Hosted API startup requires mail configuration. Use dummy values and a
  // closed loopback endpoint so this test cannot send external email.
  RESEND_API_KEY: "re_local_e2e_dummy",
  RESEND_API_BASE_URL: "http://127.0.0.1:1",
  ANSEO_MAIL_FROM: "from@example.test",
  ANSEO_MAIL_REPLY_TO: "reply@example.test",
  ANSEO_DISABLE_KEYRING: "1",
  WORKOS_CLIENT_ID: workos.clientId,
  WORKOS_JWKS_URL: workos.jwksUrl,
  WORKOS_ISSUER: workos.issuer,
});
process.chdir(path.resolve(import.meta.dirname, "../.."));

const deadline = Date.now() + 60_000;
for (;;) {
  try {
    // Any answer means the listener is up; without a token this is a 401.
    await fetch(`${apiUrl}/v1/projects`);
    break;
  } catch (error) {
    if (Date.now() > deadline) throw error;
    await new Promise((resolve) => setTimeout(resolve, 250));
  }
}

run("node_modules/.bin/next", ["dev", "-p", String(APP_PORT)], {
  ANSEO_WEB_AUTH_MODE: "workos",
  ANSEO_API_BASE_URL: apiUrl,
  ANSEO_API_KEY: "",
  WORKOS_CLIENT_ID: workos.clientId,
  WORKOS_API_KEY: `sk_test_${randomBytes(16).toString("hex")}`,
  WORKOS_COOKIE_PASSWORD: randomBytes(32).toString("hex"),
  WORKOS_API_HOSTNAME: "127.0.0.1",
  WORKOS_API_HTTPS: "false",
  WORKOS_API_PORT: String(workos.port),
  WORKOS_ISSUER: workos.issuer,
  NEXT_PUBLIC_WORKOS_REDIRECT_URI: `http://localhost:${APP_PORT}/callback`,
  NEXT_PUBLIC_TURNSTILE_SITE_KEY: "test-site-key",
  TURNSTILE_SECRET_KEY: randomBytes(16).toString("hex"),
  TURNSTILE_SITEVERIFY_URL: `${workos.url}/turnstile/siteverify`,
});
