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

Self-serve provisioning (Story 66.6) records each self-created workspace in
`workspace_provisioning_events`. The migration grants it to runtime roles that
exist already; the `GRANT … ON ALL TABLES` and `ALTER DEFAULT PRIVILEGES`
statements above cover a role created later.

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
| `RESEND_API_KEY`, `ANSEO_MAIL_FROM`, `ANSEO_MAIL_REPLY_TO` | required; boot fails without them. `ANSEO_EMAIL_FROM` overrides `ANSEO_MAIL_FROM` |
| `WORKOS_WEBHOOK_SECRET` | API; `POST /v1/webhooks/workos` answers 503 without it |
| `WORKOS_API_KEY` | API; fetches the codes and links for the auth emails |
| `ANSEO_LEGAL_ENTITY_NAME`, `ANSEO_REGISTERED_ADDRESS` | API and worker; no template is sent without both |
| `ANSEO_DASHBOARD_URL` | API and worker; base of the links in the emails |

The worker sends the credit, dunning and welcome emails, so it needs
`ANSEO_AUTH_PROVIDER=workos`, the `RESEND_API_KEY` and `ANSEO_MAIL_*` settings
and the last two rows too. With `ANSEO_AUTH_PROVIDER=workos`, the worker also
applies WorkOS memberships that arrived before their organization or user was
mapped. That sweep does not depend on the email settings.

Point a WorkOS webhook at `https://<api host>/v1/webhooks/workos` for
`email_verification.created`, `password_reset.created`, `invitation.created`,
`organization_membership.*`, `user.deleted` and `session.revoked`.

In WorkOS, create the role slugs `owner`, `admin`, `billing`, `operator` and
`viewer`. The default `member` role is refused with 403.

An active membership whose role slug is not one of those five, or that has no
role slug, is not applied: it creates no role, and it never removes or changes
the role the member already has. It carries no information about the role, so
it also never hides another event that does. It is logged as a warning in two
places:

- `workos_webhook.unknown_role`, in the API log, for each such membership
  event the webhook handles. It does not matter whether the user and the
  organization are mapped yet, or whether the event changes what is stored.
  The line has the event id, the membership id, the WorkOS user id, the WorkOS
  organization id and the slug (empty when the membership has no role). A
  repeat delivery of an event that was already processed is answered as
  `duplicate` and logs nothing more. A delivery that failed and is retried
  logs the line again. This is the only complete record of unknown slugs: a
  slug that arrives after a known role for the same membership is not stored,
  and a slug that arrives before one is replaced by it.
- `email.membership_unknown_role`, in the worker log, when the sweep applies a
  member whose stored memberships include one with such a slug. That is the
  case only while nothing else is known about that membership. The line has
  the WorkOS user id, the WorkOS organization id and the slug.

So the same slug can appear in both logs: in the API log from the event, and
in the worker log from the stored row, each time the sweep applies that
member. Both lines mean the same thing: check the member's role in WorkOS.

The role always follows from the membership events received, whatever order
WorkOS delivers them in, in the API and in the worker sweep alike:

- For each membership, the newest event that is a deletion, a status other
  than `active`, or an active status with one of the five slugs counts. A
  deletion is final for that membership id. An older event of this kind that
  arrives after a newer event with an unknown slug still counts.
- Ties are settled by a fixed rule, so the stored state of a membership id is
  also the same in every delivery order: at the same event time a status
  other than `active` wins, then the role later in the order `owner`, `admin`,
  `operator`, `billing`, `viewer` (any other slug ranks below these), then
  the greater slug text (a missing slug last); of several deletions the
  earliest is kept.
- The member's role is the role of the newest active membership with one of
  the five slugs.
- With no such membership, a membership that is deleted or no longer active
  in WorkOS removes the role. A deletion also removes the member's brand
  grants, once per membership id, including when the member was added again
  and that event arrived first; a suspension keeps them.
- A member for whom only unknown slugs were ever received keeps the role
  already held, if any.

Provisioning (`POST /v1/workspaces`), the webhook and the worker sweep use the
same list of five roles. It is one constant, `KNOWN_ROLES` in
`crates/storage/src/repositories/workos_memberships.rs`; the access-token
check reads it too.

Each membership event the API handles gets one of these outcomes in
`workos_webhook_events.outcome`:

| Outcome | Meaning |
|---|---|
| `membership_recorded_unmapped` | the organization or the user is not mapped yet; the event was stored and nothing else was done |
| `membership_role_unknown` | the event is active with a role slug that is not one of the five (or with none); it changed no role. The stored memberships were applied all the same |
| `membership_synced` | the member's role was set from the stored memberships |
| `membership_removed` | the member's role was removed |
| `membership_not_applied_user_deleted` | the WorkOS user was deleted: the stored memberships name a role, it was not written, and nothing was removed |

Provisioning uses the same stored memberships. `POST /v1/workspaces` stores
each WorkOS membership it uses as one more event, with a time taken before it
read WorkOS, and the role is then what the stored memberships say. So the
`organization_membership.created` event that WorkOS sends for the owner of a new organization changes no role, whether it arrives before or
after the workspace is created, if it carries the slug `owner` or a slug that
is not one of the five. An event created after that time with another known
role, a suspension or a deletion counts as a later change and is applied. If
it is already stored when provisioning writes a new workspace, provisioning
writes nothing, logs `provisioning.superseded` and answers 503; a later
request reads WorkOS again. A user who joins an organization gets the role of
such an event instead. `docs/hosted-web-auth.md` has the details.

**Operator requirement: a synchronized clock on the API host (for example
NTP).** The time of the state that provisioning stores comes from the API
clock, minus a safety margin of 30 seconds. Membership event times come from
the WorkOS clock.

- API clock ahead of WorkOS by more than 30 seconds: a suspension or a lower
  role set in WorkOS just after a user joined or created a workspace can be
  ignored. If WorkOS sends no later event for that membership, the user keeps
  the old role until someone changes the membership in WorkOS again. A deletion
  is not affected.
- API clock behind WorkOS: an out-of-date event can win until the later one
  arrives, or `POST /v1/workspaces` answers 503 with `provisioning.superseded`
  in the log until the API clock is more than 30 seconds past the time of the
  stored event. No change is lost.

The 30 seconds are a chosen margin, not a measured one. Because of it, an
event created up to 30 seconds before the request counts as newer than what
the request read. If that event is out of date (the membership was changed
again in WorkOS before the request), a user who joins an organization gets
the role of that event until the later event arrives. That role can be higher
than the one WorkOS shows. If WorkOS never delivers the later event, the role
stays until the membership changes in WorkOS again; compare
`operator_org_roles` with the membership in WorkOS when in doubt.
`docs/hosted-web-auth.md` has an example. A 503 with `provisioning.superseded` that repeats for longer
than about a minute for the same user points to a clock that is behind, or to
a membership that was changed in WorkOS: compare the stored row in
`workos_memberships` with the membership in WorkOS.

`user.deleted` is recorded for every WorkOS user id. In one transaction the API
writes a tombstone (`workos_deleted_users`), deactivates the operator mapped to
that id if there is one, revokes its stored sessions, and marks the event
processed. The outcome stored in `workos_webhook_events.outcome` is one of:

| Outcome | Meaning |
|---|---|
| `user_tombstoned_unmapped` | no operator was mapped; the tombstone was recorded |
| `user_already_tombstoned` | no operator was mapped; the tombstone was already there |
| `operator_deactivated` | the mapped operator was deactivated; the tombstone is recorded |
| `operator_already_deactivated` | the mapped operator was deactivated earlier; the tombstone is recorded |

After a tombstone, `POST /v1/workspaces` answers 403 `account_deactivated` for
that user before it calls the WorkOS API, whether or not WorkOS still knows the
user. The checks of the token, the switch, the rate limits, the request body
and Turnstile come first. A deactivated operator gets the same answer. Neither the webhook (`membership_not_applied_user_deleted`) nor
the worker sweep (`email.membership_not_applied_user_deleted` in its log)
gives them a role or changes one. Removals still apply to a deleted user: a
deleted or inactive membership that was not applied yet removes their role in
that organization (`membership_removed`), also when another membership of
theirs there is active, and a deleted membership removes their brand grants
there. A membership event with an unknown role slug logs the same warning for a
deleted user as for anyone, and is `membership_role_unknown` when the user has
an operator. No code path removes a tombstone.

Locks: `user.deleted`, the membership handler, the worker sweep and
provisioning all take a lock on the WorkOS user first, and membership locks of
that user only after it. So these locks cannot deadlock.

The receiver writes `workos_webhook_events`, `workos_memberships` and
`workos_deleted_users` as the runtime role of section 1.1. The tombstone
migration also grants `workos_deleted_users` to a runtime role that already
has rights on `operators`; the other two tables come from the default
privileges or the `GRANT … ON ALL TABLES` statement of section 1.1.

#### Self-serve workspace creation (`POST /v1/workspaces`)

Off unless switched on. Opening sign-ups is the owner's decision.

| Variable | Notes |
|---|---|
| `ANSEO_SELF_SERVE_PROVISIONING` | `on`/`true`/`1` or `off`/`false`/`0`; unset is off; anything else stops the boot. Set the same value on the API and on `apps/web`: the web app reads it to show or hide the create action |
| `WORKOS_API_KEY` | required when on |
| `TURNSTILE_SECRET_KEY` | required when on |
| `TURNSTILE_SITEVERIFY_URL` | only to override Cloudflare's Siteverify URL (tests) |
| `ANSEO_CLIENT_IP_HEADER` | header carrying the client address, set by the BFF or proxy |
| `ANSEO_TRUSTED_PROXIES` | addresses or CIDR ranges allowed to set that header; required with it |

Set the last two whenever `apps/web` or a proxy sits in front of the API, and
list the BFF or proxy address in `ANSEO_TRUSTED_PROXIES`. The header is ignored
from any other peer. Without them no per-address limit applies at all, because
the peer may be the BFF itself; the per-user limit still applies. On `apps/web`,
set `ANSEO_WEB_CLIENT_IP_SOURCE_HEADER` to the header the hosting platform sets
to the real client address (for example `Fly-Client-IP`) and `ANSEO_CLIENT_IP_HEADER`
to the same header name the API reads; the BFF then forwards that one address.

Log events to watch. None of them has a field for a token or an email address.
Only those with `workos_user_id` in the column "Fields" say which user it was about.

| Event | Level | Fields | What to do |
|---|---|---|---|
| `provisioning.workos_organization_left` | warning | `workos_user_id`, `workos_org_id`, `created_by_request`, `reason`. With the reason `creation_unanswered`: `external_id` instead of `workos_org_id` | A request left in WorkOS an organization for a self-created workspace, or possibly one, that no workspace is known to be bound to. Follow the steps below |
| `provisioning.workos_organization_cleanup_failed` | warning | `workos_user_id`, `workos_org_id` | The API tried to delete the organization it had created for a user who is gone, and WorkOS did not confirm it. Follow the steps below; do not delete it without them |
| `provisioning.workos_organization_discarded` | info | `workos_user_id`, `workos_org_id` | The API deleted the organization it had created for a user who is gone, or WorkOS answered that it does not exist (404). Nothing to do, except at the first such line: look in WorkOS whether the organization is really gone |
| `provisioning.workos_failed` | error | `operation`, `status`, `error`. No `status` when WorkOS gave no answer or the answer was about something else | A call to WorkOS failed or its answer was not usable. `operation` names the call. The line does not say which user it was about. Most such requests answer 503; a request can also recover with a second call. Many lines with the same `operation` point to an outage or to a wrong assumption about WorkOS: see "Before sign-ups open" below |
| `provisioning.workos_listing_too_long` | error | `operation` | A WorkOS list did not end after 20 pages. It counts as a failed call |
| `provisioning.superseded` | info | `workos_user_id` | The request answered 503 because the stored membership events do not give the role that the request read (a newer event, or a deleted membership). See the text on the two clocks above |
| `workspace_provisioning.unknown_role` | warning | `workos_user_id` | A WorkOS membership has no role or one that is not an Anseo role. It was skipped. Correct the role in WorkOS |

A 404 from WorkOS is logged as `provisioning.workos_failed` for
`list_memberships`, `list_invitations`, `create_organization`,
`create_membership` and `update_membership`. For `get_user`,
`get_organization` and `delete_organization` it is a normal answer and is not
logged.

**Steps for `provisioning.workos_organization_left` and
`provisioning.workos_organization_cleanup_failed`.** They are the same for
every reason. Keep their order: a user can try again between any two of them.
Run the queries on the primary database, not on a replica: a replica can lack
a workspace that was just committed.

1. **Find the organization in WorkOS**, by the `workos_org_id` of the warning. With the reason `creation_unanswered` the warning has no organization id: look for the organization with the `external_id` of the warning and take its organization id. If WorkOS has no such organization, there is nothing to delete; stop. If WorkOS has more than one with that external id, take each of them through the steps. With `creation_unanswered` look once more a quarter of an hour later, in case WorkOS finished the creation late.
2. **Find out whether a request can still bind it.** Do this before step 3, never after it.
   1. `SELECT id, deactivated_at FROM operators WHERE workos_user_id = '<workos_user_id>'`. If there is a row, no request can bind the organization from now on: a new workspace and its operator are committed together, and a user who has an operator, active or not, never gets another workspace from a request. Go to step 3.
   2. No row: `SELECT deleted_at FROM workos_deleted_users WHERE workos_user_id = '<workos_user_id>'`. If there is a row, every write for this user is refused from now on. Go to step 3.
   3. No row in either: look the user up in WorkOS by the user id.
      - **WorkOS no longer has the user.** The `user.deleted` event has not been recorded yet, and a request that is still running can commit a workspace. Do not delete the organization yet. Start step 2 again when the event has been recorded. If it never is, wait one hour from the moment you saw that the user is gone, then go to step 3. New requests of this user are refused with 401, and a request runs for minutes at most.
      - **WorkOS still has the user.** Do not delete the organization; stop. A request of this user can bind it at any moment. This is also so while their requests are refused (for example 403 `membership_removed` or 409 `invitation_pending`), because that can end when the membership or the invitation changes in WorkOS. Note the organization and run these steps again later: they come to an end when the user has an operator or is deleted. If the user joined another organization, the operator row is there and the steps lead to the deletion.
3. **Right before every deletion**, also when you ran it earlier: `SELECT id FROM organizations WHERE workos_org_id = '<organization id>'`.
   - There is a row: stop. The organization has a workspace. Never delete it.
   - There is no row: delete the organization in the WorkOS dashboard now. If anything comes between this query and the deletion, run the query again first.

When the API process stops during a request, or the request panics because
of a bug, no warning names an organization that WorkOS had already created, and
the organization stays there. A restart that waits for open connections does not wait
for a request whose caller has closed the connection. Such an organization has
an external id that starts with `anseo-selfserve:`, and no row of
`organizations` has its id in `workos_org_id`. The same steps apply to it; the
WorkOS user id is the external id without `anseo-selfserve:`.
`docs/hosted-web-auth.md` lists the reasons the first event carries.

**Before sign-ups open.** Do all of this before the switch is on for real
users:

1. Try the full flow against a real WorkOS environment. First create the role
   slugs there (item 3) and point its webhook at this API (section 1.2). This
   has never been done from this repository; the tests use a local fake.
   Compare the result of EVERY step with the expected one; looking for 503 is
   not enough.
   `docs/hosted-web-auth.md` ("Trial steps") has the steps in full. The
   letters are the same there.

   | Step | Expected result |
   |---|---|
   | A. New user | 201, role `owner`, one workspace |
   | B. The same user again, a few minutes later | 200, same `org_id`, role still `owner` |
   | C. New user whose WorkOS organization exists already, with the role `viewer` | 201, role `owner`, that same organization |
   | D. Invited user who has not accepted | 409 `invitation_pending` |
   | E. As D, with a capital letter in the invited address | 409 `invitation_pending` |
   | F. The user of D after accepting | 200, the inviting workspace, the invited role |
   | G. Invited user who accepted and was removed in WorkOS | 403 `membership_removed` |
   | H. User added in WorkOS **without an invitation**, then deactivated | 403 `membership_removed` |
   | I. Role changed in WorkOS | 200 with the new role; webhook outcome `membership_synced` |
   | J. Member removed in WorkOS, then added again | 403 `membership_removed`, then 200 |
   | K. User deleted in WorkOS, with a token that has not expired | 401 until the event is recorded, then 403 `account_deactivated` |

   During the steps the API log has none of the events
   `provisioning.workos_failed`, `provisioning.workos_listing_too_long`,
   `provisioning.workos_organization_left` and
   `workspace_provisioning.unknown_role`.

   The steps do not show every wrong assumption. Make the four direct checks
   of `docs/hosted-web-auth.md` too: P1 paging of lists, P2 external id and
   deletion of an organization, P3 the fields and states of invitations, P4 a
   deleted user.

   **Some wrong assumptions do not fail closed.** The caller gets a normal
   answer, and the log need not show anything:
   - an invited user, a removed user or a **deactivated member** gets 201 and a
     workspace of their own instead of 409 or 403 (steps D, E, G and H, and P3);
   - only the first page of a list is read (P1);
   - a member gets or keeps an old role, or the operator of a deleted user is
     not deactivated, because WorkOS answers with an old state or sends no
     event. The steps show this only for the changes made in them.

   "What shows a wrong assumption" in `docs/hosted-web-auth.md` goes through
   every assumption and names the step or the check.
2. Confirm in the WorkOS dashboard that the access-token duration is 10
   minutes or less (`docs/hosted-web-auth.md`, `session.revoked`).
3. Create the five role slugs in WorkOS (section 1.2 above).
4. Set the client address headers (the table and the paragraph above). The
   header named in `ANSEO_WEB_CLIENT_IP_SOURCE_HEADER` must be one the hosting
   platform sets itself, so that a client cannot send its own value.
5. Run a synchronized clock on the API host (the operator requirement above).

Limits, per API process: 5 attempts per WorkOS user and 20 per client address,
each refilling at one a minute. A user who already has a workspace: 60 per user
(one a second) and 300 per address (five a second). Over a limit is 429 with
`Retry-After`.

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
2. Trigger a WorkOS password reset for each migrated user. The API sends the
   reset email itself when the `password_reset.created` webhook reaches it
   (section 1.2). Keep the WorkOS default email for password reset enabled
   until that webhook is delivering, then switch it off: with both on, the user
   gets two emails.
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
