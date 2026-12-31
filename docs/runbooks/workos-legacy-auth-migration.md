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

Crawler events and this release (migration
`20261229036500_crawler_events_project_key.sql`, hosted and self-host):

- **Errors during the release.** The migration replaces the unique key of
  `crawler_events`. An API from before this release cannot write crawler
  events under the new key: `POST /v1/crawlers/ingest` answers 500 from the
  moment the migration is applied until the new API runs. Nothing is stored
  for such a request, so post those lines again afterwards. This is only
  true for an old API process that was already running when the migration
  was applied. This window cannot be removed: the old key is the fault, and
  the old API works only with the old key.
- **No way back to the old build without a restore.** An API or a worker
  from before this release does not start on a database that has this
  migration: at boot it finds a migration it does not know and stops. So an
  old API process that restarts in the window above does not come back, and
  then every route is down, not only crawler ingest. After a failed release,
  go forward: start the new API, or a fixed build that contains this
  migration. Going back to the old build needs a database restore from
  before the migration. Do not delete the migration's row in
  `_sqlx_migrations`: the old key would still be missing.
- **Large `crawler_events` table.** The migration builds a unique index, and
  crawler writes wait while it is built. To avoid the wait, run this one
  statement by hand before the upgrade, outside a transaction, as the
  migration role:

  ```sql
  CREATE UNIQUE INDEX CONCURRENTLY crawler_events_project_source_raw_unique
      ON crawler_events (project_id, source_adapter, raw_event_id);
  ```

  The migration then uses that index. If the statement fails, it leaves an
  invalid index behind and the migration stops on it. Run
  `DROP INDEX crawler_events_project_source_raw_unique;` and start again.
- **What counts as one crawler hit.** A record without an id of its own gets
  an id made of what its row stores: the time, the bot, the path, the status,
  the region and the client address in its stored form. The posted line is
  not hashed, so the id tells nothing about the address that the row does not
  store.
  - Hits with the same stored content in different posts count once. Access
    logs have one-second times, so two real hits of one bot on one path in
    the same second, from the same stored address, count once when they
    arrive in different posts. In one post both count.
  - This also holds for hits that differ only in something the row does not
    store: the method, the response size, the referrer, the exact agent
    text, and in `truncated` mode the hidden part of the address.
  - A line whose time cannot be read is stored with the time of ingest, and
    its id holds no time. Such lines with the same bot, path, status and
    stored address count once across posts.
  - A line ingested before this release is stored once more if it is posted
    again, because its id used to be its position in the request.
  - The same line posted again with another privacy mode, or in `hashed` mode
    after a change of `ANSEO_CRAWLER_PRIVACY_SALT`, is stored once more,
    because its stored address is another value. A record without a client
    address is not stored again.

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

Unchanged. An API key keeps single-tenant behavior: no caller context is created, so role checks are skipped and the key is allowed every capability (allow-all RBAC). Tenant routes take a project API key in `X-Anseo-API-Key` (the
deprecated header alias still works). Access tokens are not accepted. The
operator surfaces take `ANSEO_OPERATOR_API_KEY`. Brand and prompt renames
behave as before. The new rename cases `409 project_exists`,
`409 rename_blocked_has_verdicts`, `409 rename_blocked_has_secrets`,
`503 vault_unavailable` and `503 secret_store_unavailable` are hosted-only.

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
- `POST /v1/crawlers/ingest` writes to the key's project and stores each
  crawler hit once per project. Hits the same project already posted are
  not stored again, and `ingested` counts only the new rows. Two equal hits in
  one request are two hits. No other project's lines, in the same organization
  or another, change what is stored or what `ingested` reports. Crawler
  metrics, the ratio and the Grafana query read only the key's project. The
  crawler tables have no row security; the project filter in the queries is
  what separates projects. Section 1.1 says what counts as one hit and what
  is stored once more. Self-host follows the same rule.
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
  be read, it answers `503 secret_store_unavailable`. These rename cases are
  hosted-only.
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
