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

**Do not point `DATABASE_URL` at a restricted role until these are resolved.**
Story 66.1 does not solve them:

- API-key lookup reads `api_keys`, which is under row security, before any
  organization is known. Under a restricted role, keys outside the role's
  default organization stop authenticating.
- Boot runs migrations and reads `projects` and `api_keys`. Migrations need a
  role with DDL rights, and the boot reads need an organization context
  (for example `ALTER ROLE <role> SET app.org = '<default-org-uuid>'`).
- Public benchmark reads must not query tenant tables directly (`anseo#142`).
- The worker must set `app.org` inside its transactions before it can run
  under the same role.

### 1.2 Configuration

Build the API with `--features workos` (`cargo build --release -p anseo-api
--features workos`). Without it, `ANSEO_AUTH_PROVIDER=workos` stops the boot.

| Variable | Notes |
|---|---|
| `ANSEO_AUTH_PROVIDER` | `workos` |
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

## What access tokens can reach

A signed-in user can read runs, citations, visibility, comparisons, anomalies,
analytics, brands, schedules and recommendations; manage prompts and alert
rules; and change a recommendation's state, as their role allows. Every other
route answers 403 to an access token, including project management, running
prompts, schedule changes, recommendation generation and setup.
