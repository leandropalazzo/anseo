# Runbook: move legacy email/password accounts to WorkOS (Story 66.1)

Scope: hosted Citation Intelligence deployments switching
`ANSEO_AUTH_PROVIDER` from `legacy` to `workos`. Self-hosted API-key
authentication is not affected.

Nothing here runs by itself. Every live step (WorkOS, Resend, database,
deploy) needs the owner's approval.

Legacy signup stored an unsalted SHA-256 of the password. **Those hashes are
never imported into WorkOS.** Every user sets a new password.

## 1. Before the switch

### 1.1 Database role: a release blocker

Tenant isolation needs a role that is neither superuser nor `BYPASSRLS`:

```sql
SELECT rolname, rolsuper, rolbypassrls FROM pg_roles WHERE rolname = current_user;
```

In production mode (`ANSEO_AUTH_PROVIDER=workos` or `ANSEO_ENV=production`) a
role with either flag makes `/healthz` answer 503.

Use two roles. Migrations run under the **migration role**, which has DDL
rights. The API's runtime `DATABASE_URL` uses a **`NOSUPERUSER NOBYPASSRLS`
role**.

```sql
CREATE ROLE anseo_app LOGIN NOSUPERUSER NOBYPASSRLS PASSWORD '<secret>';
GRANT USAGE ON SCHEMA public TO anseo_app;
GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA public TO anseo_app;
GRANT USAGE, SELECT ON ALL SEQUENCES IN SCHEMA public TO anseo_app;
-- Run as the migration role, so tables added later are granted too.
ALTER DEFAULT PRIVILEGES IN SCHEMA public
    GRANT SELECT, INSERT, UPDATE, DELETE ON TABLES TO anseo_app;
ALTER DEFAULT PRIVILEGES IN SCHEMA public
    GRANT USAGE, SELECT ON SEQUENCES TO anseo_app;
```

The Stripe webhook resolves a customer to its organization with
`resolve_org_by_stripe_customer` before any tenant scope exists, and `PUBLIC`
cannot execute it. What you have to do depends on when `anseo_app` is created:

- **Role created before the migrations are applied** (a new database): run the
  block above as written, including `ALTER DEFAULT PRIVILEGES` as the migration
  role, then apply the migrations. The migration grants the function to the
  role. Run nothing else.
- **Role created after the migrations are applied** (an existing database, or a
  replacement role): run the block above, then run this statement as the
  migration role:

```sql
GRANT EXECUTE ON FUNCTION resolve_org_by_stripe_customer(TEXT) TO anseo_app;
```

Do not grant it to read-only or analytics roles.

On each release, apply the migrations before starting the new API:

```bash
sqlx migrate run --source crates/storage/migrations --database-url "$MIGRATION_DATABASE_URL"
```

The organization backfill moves the rows of hosted projects to the owning
organization: `projects.organization_id`, or `projects.org_id` when
`organization_id` is NULL and `org_id` is not the default organization. The
latter are hosted projects created through the API before this release; they
also get `organization_id = org_id`, and their API keys then authenticate into
that organization. Self-host projects are not changed. The backfill leaves rows
it cannot attribute unchanged and reports their number per table. To list them
afterwards:

```bash
psql "$MIGRATION_DATABASE_URL" -f crates/storage/verification/tenant_org_ambiguous_rows.sql
```

The API skips its boot-time migration when the database already holds exactly
the migrations built into it. Otherwise it tries to apply them and, under the
runtime role, fails to start. Boot reads and seeds run in the `default`
organization, so keep the deployment's configured project there.

Under the runtime role, API requests set `app.org` as follows:

- Access-token and API-key requests use the caller's organization.
- Operator-key routes with an organization id in the path (`/v1/orgs/:org_id/…`,
  `/v1/admin/orgs/:org_id/…`) use that organization.
- Operator reads and entity erasure that span tenants (consent records and
  events, KEK status, brand accuracy) visit one organization at a time.

Not covered by Story 66.1; resolve these before relying on them under the
runtime role:

- Public benchmark reads must not query tenant tables directly (`anseo#142`).

From Story 70.2 the worker's scheduled runs, orphan reaping, webhook delivery
and ETL jobs run inside the owning organization's scope, taken from the project
row. Work whose organization cannot be resolved is skipped or fails; it is not
run in the `default` organization. That release also moves existing hosted rows
to their owning organization in a migration. The migration role must own the
tenant tables; the migration fails, and changes nothing, if it cannot see or
update the rows it needs to move.

### 1.2 Configuration

Build the API with `--features workos` (`cargo build --release -p anseo-api
--features workos`). Without it, `ANSEO_AUTH_PROVIDER=workos` stops the boot.

| Variable | Notes |
|---|---|
| `ANSEO_AUTH_PROVIDER` | `workos`, on the API and on the worker. The worker then bills every project's scheduled runs, including those of the default organization. |
| `WORKOS_CLIENT_ID` | required |
| `WORKOS_ISSUER`, `WORKOS_JWKS_URL` | optional; read from the OpenID configuration when unset |
| `WORKOS_AUDIENCE` | only if a JWT template adds `aud` |
| `RESEND_API_KEY`, `ANSEO_MAIL_FROM`, `ANSEO_MAIL_REPLY_TO` | required; boot fails without them |

In WorkOS, create the role slugs `owner`, `admin`, `billing`, `operator` and
`viewer`. The default `member` role is refused with 403.

## 2. Plan (dry run)

```bash
DATABASE_URL=postgres://... python3 -I scripts/migrate-legacy-operators-workos.py > plan.json
```

It lists operators with `password_hash IS NOT NULL` without reading the hash.
It makes no WorkOS call and no database write. Resolve every `manual_review`
entry (missing or shared email) by hand. `plan.json` holds email addresses:
keep it off shared storage and delete it afterwards.

## 3. Create users and organizations in WorkOS

For each `migrate` entry, create or invite the WorkOS user by email, without a
password. For each organization those users belong to, create the WorkOS
organization and its memberships with the matching role slug, then link it:

```sql
UPDATE organizations SET workos_org_id = 'org_...' WHERE id = '<anseo-org-uuid>';
```

A token for an unlinked organization or user is refused with 401. Nothing is
provisioned automatically.

## 4. Link users

Record the results as JSON:

```json
[{"operator_id": "<uuid>", "workos_user_id": "user_...", "verified": false}]
```

```bash
python3 -I scripts/migrate-legacy-operators-workos.py link-sql --results results.json
```

Review the printed SQL, then run it.

## 5. Reset passwords and switch

1. Deploy with `ANSEO_AUTH_PROVIDER=workos`. Legacy signup, verify-email and
   both SSO stub routes now answer `410 Gone`.
2. Trigger a WorkOS password reset for each migrated user. Until the Anseo
   templates ship (Story 66.3), leave WorkOS default emails enabled.
3. Set `"verified": true` for a user only after they have signed in.

## 6. Null the legacy hashes

```bash
python3 -I scripts/migrate-legacy-operators-workos.py null-sql --results results.json
```

Only `verified` rows are included, and only while the link still matches.
Review, then run. Dropping the column is a later migration.

## Rollback

Before step 6, setting `ANSEO_AUTH_PROVIDER=legacy` restores the previous
routes. The new columns are nullable and can stay.

## Authentication after the switch

`ANSEO_AUTH_PROVIDER` selects one of two behaviours. An unknown value, or
`workos` with missing configuration, stops the boot.

### Self-host (`legacy`, the default)

Authentication is unchanged. An API key keeps single-tenant behavior: no caller context is created, so role checks are skipped and the key is allowed every capability (allow-all RBAC). Tenant routes take a project API key in `X-Anseo-API-Key` (the
deprecated header alias still works). Access tokens are not accepted. The
operator surfaces take `ANSEO_OPERATOR_API_KEY`.

Brand and prompt renames changed in Story 70.4: they now use the same code as
when hosted, except that self-host checks the secret store more strictly (see
`503 secret_store_unavailable` below). A brand rename moves the project's
records that the database role can see, including grants, project-scoped BYO
keys, audit runs, crawler events, ground-truth facts and recommendations, and
updates dashboard references, all in one transaction. It is refused, changing
nothing, with:

- `409 rename_blocked_has_runs` once the project has prompt runs;
- `409 rename_blocked_has_verdicts` if it has accuracy verdicts that the
  database role can see;
- `409 rename_blocked_has_secrets` while the secret store holds a provider
  secret or benchmark key tied to the project id. Back those secrets up and
  remove them, rename, then save them again under the new project id;
- `409 rename_blocked_unmovable_rows` if some records cannot be moved. There are
  two causes. Records in a table with a foreign key to projects were not moved,
  because the database role is subject to row security and cannot see them, for
  example default-organization ground-truth facts that carry no organization. Or
  the database role can see a record, such as an audit run or a recommendation,
  that is stored under another organization than the project, and the database's
  organization guard rejects the move. The API log then names the table;
- `409 project_exists` if the name is taken;
- `503 vault_unavailable` if project-scoped BYO keys cannot be encrypted again;
- `503 secret_store_unavailable` if a backend of the secret store cannot be read
  and no other backend holds the secret being looked up. Examples are a secrets
  file whose passphrase is missing or wrong, and an OS keyring that is locked,
  denied or unavailable. On a host without a usable keyring, set
  `ANSEO_DISABLE_KEYRING=1` to leave the keyring out of the secret store.

Any other database error answers 500 and also changes nothing: `rename_failed`
from the rename transaction, `storage_error` from the checks before it.

A database role that is subject to row security does not detect accuracy
verdicts, grants or recommendations that it cannot see. The rename then succeeds
and those records keep the old project id.

### Hosted (`workos`)

Send exactly one credential. A request with both a `Bearer` token and an API
key, whether a project key or the operator key, answers
`400 mixed_credentials` on tenant and operator surfaces alike.

**Signed-in users** (`Authorization: Bearer`) act with their stored role:

- `owner` and `admin` reach every brand of their organization. `operator` and
  `viewer` reach only brands they hold a `brand_grants` row for, so create
  those grants before switching; without one, brand-data requests answer 403.
- An `operator` who creates a project is granted that project.
- `billing` reaches billing and organization-wide reads, no brand data.
- Every capability a route needs comes from the role matrix. This includes
  billing self-serve, project management, prompts, schedules, runs,
  dashboards, governed analytics and audits.

**Project API keys** act with the `operator` role on their own project only:

- Naming another project in `X-Anseo-Project` or in the path answers
  `403 project_key_forbidden`; a project the organization does not have
  answers 404; another project's run or dashboard answers 404.
- With no header the key's project is used.
- Project and dashboard lists are limited to the key's project. A dashboard is
  visible to a key only when it has at least one widget, every widget reads
  that project and it has no domain filter. A key cannot create a dashboard
  without widgets or remove a dashboard's last widget. Organization-wide analytics recipes are refused.
- `GET /v1/benchmark/leaderboard` and `GET /v1/benchmark/profile/:domain` count
  and rank only the citations of the key's project. A hosted key without a
  project scope answers 403. `/v1/entities/:domain` reads the shared entity
  registry and returns no citation data.
- Refused to every key: creating and archiving projects, BYO-key and analytics model key
  changes, dashboard share links, billing, deployment-wide settings (provider
  API keys, ClickHouse install), account sessions, MCP call logs.

**Behaviour changes for existing hosted integrations:**

- A key can no longer read a sibling project of its organization.
- Prompt runs, manual schedule runs and AI suggestions made with a key are now
  charged Run Credits, the same as for users. Without a balance a run is stored
  as `paused_insufficient_credits` and a suggestion answers
  `402 insufficient_credits`.
- `/v1/analytics/site-overview` and `/v1/analytics/funnels` (Anseo's own public
  site), `/v1/plugins`, `/v1/marketplace/plugins` and plugin install, upgrade and
  removal now need the operator key; tenant keys and tokens are refused. The
  anseo-web admin console calls none of these routes, so it needs no change.
- Prompt runs, manual schedule runs, recommendations, prompt similarity and
  ingestion use the selected project's own brand and prompts, never the boot
  `anseo.yaml`.
- `POST /v1/audit` fetches only public `http` and `https` addresses. Private,
  loopback and other internal addresses are refused on every redirect.
- Creating a project, or renaming a brand, to a name that is already taken
  answers `409 project_exists`. A rename keeps the project's grants, BYO keys,
  history and dashboard references. Project-scoped BYO keys are encrypted again
  for the new project id; if the vault cannot do that, the rename answers
  `503 vault_unavailable` and changes nothing. A project with accuracy verdicts
  cannot be renamed and answers `409 rename_blocked_has_verdicts`. If the
  secret store holds a provider secret or benchmark key tied to the project
  id, the rename answers `409 rename_blocked_has_secrets`; if the store cannot
  be read, it answers `503 secret_store_unavailable`. When hosted, a backend
  that cannot be read counts as empty as long as another backend answers. If
  row security hides records from the database role in a table with a foreign
  key to projects, or the database's organization guard rejects moving a record
  that is stored under another organization than the project, the rename answers
  `409 rename_blocked_unmovable_rows` and changes nothing. The self-host section
  above lists the same codes and the records a rename does not detect.
- Brand claims (`POST /v1/entities`, `/v1/verification/start` and
  `/v1/verification/check`) are self-host only, so no tenant can claim a brand
  when hosted.
- `/v1/setup/status` reports only which providers are configured.
- `/v1/analytics/ask` costs no Run Credits. Its fair-use limit is shared by the
  organization's users and keys.

**Operator key.** `ANSEO_OPERATOR_API_KEY` still guards `/v1/orgs/**`,
`/v1/admin/**`, `/v1/operator/**` and dispute review. A tenant key or token never
satisfies it.

**MCP.** `anseo-mcp` sends a project API key, so the key rules above apply to
every tool call. Set its project to the key's project or leave it unset.

The per-route rules are in `apps/api/src/middleware/route_access.rs`. A route
without a rule is closed to tokens and hosted keys.
