# Hosted sign-in for the dashboard (`apps/web`)

The dashboard runs in one of two modes, chosen by `ANSEO_WEB_AUTH_MODE`.

| Value    | Mode                                                              |
|----------|-------------------------------------------------------------------|
| _unset_  | **Self-host** (default). No sign-in; the shared API key is used.   |
| `workos` | **Hosted**. Users sign in with WorkOS AuthKit.                    |

Any other value, or any `WORKOS_*` / `NEXT_PUBLIC_WORKOS_*` variable set while
the mode is unset, stops the server at startup.

## Configuration (hosted)

| Variable | Required | Notes |
|---|---|---|
| `ANSEO_WEB_AUTH_MODE` | yes | `workos` |
| `ANSEO_API_BASE_URL` | yes in practice | API built with `--features workos` and `ANSEO_AUTH_PROVIDER=workos`. |
| `WORKOS_CLIENT_ID` | yes | |
| `WORKOS_API_KEY` | yes | Server only. |
| `WORKOS_COOKIE_PASSWORD` | yes | At least 32 random characters. Seals the session cookie. |
| `NEXT_PUBLIC_WORKOS_REDIRECT_URI` | yes | `https://<host>/callback` (`http` only on loopback). Set it at build and at run time. |
| `TURNSTILE_SECRET_KEY` | yes | Server only. |
| `NEXT_PUBLIC_TURNSTILE_SITE_KEY` | yes | Public. |
| `WORKOS_COOKIE_DOMAIN`, `WORKOS_COOKIE_NAME`, `WORKOS_COOKIE_MAX_AGE` | no | |
| `WORKOS_COOKIE_SAMESITE` | no | Only `lax` is accepted. |
| `ANSEO_SELF_SERVE_PROVISIONING` | no | Story 66.6. `on`/`true`/`1` shows the create-workspace action; unset or `off`/`false`/`0` hides it; anything else stops the boot. Use the same value as the API. |
| `ANSEO_WEB_CLIENT_IP_SOURCE_HEADER`, `ANSEO_CLIENT_IP_HEADER` | no | Story 66.6. The platform header holding the real client address, and the header the API reads from its trusted BFF. When both are set, `POST /api/workspaces` forwards that address for the API per-address limit. |

`ANSEO_API_KEY` is never read in hosted mode, and no request carries it. Do not
set it on a hosted deployment.

In the WorkOS dashboard register the redirect URI, set the sign-out redirect to
the application origin, and point invitation links at `https://<host>/invite`.

The API needs `WORKOS_CLIENT_ID`, `WORKOS_JWKS_URL` and `WORKOS_ISSUER`, and a
mapped user, organization and role for each person who should see data.

## Flows

- **Sign in.** Any page except those below redirects a visitor without a session
  to AuthKit, which returns to `/callback` and then to the page asked for. Return
  targets outside this origin are replaced with `/`.
- **Public paths.** `/login`, `/signup`, `/signup/verify`, `/callback`,
  `/logout`, `/invite`, `/no-workspace`, `/sign-in-again`, `/api/health`, static
  assets, and share links (`/shared/...`, `/api/shared/...`). Share links never
  read, set or refresh a session.
- **Session.** AuthKit seals the tokens in an `HttpOnly`, `SameSite=Lax` cookie
  (`Secure` on https). Browser code never sees them. The request gate
  (`proxy.ts`) refreshes an expiring session.
- **API calls.** Server renders and route handlers send the user's own access
  token. If the API answers `401 auth_invalid`, the session is refreshed once and
  the call retried once; if the refresh fails the session is cleared. No other
  response is retried. When a freshly refreshed token is still refused, the
  session is cleared and the user lands on `/sign-in-again`, which has a Sign in
  button and does not redirect by itself.
- **Concurrent refresh.** Refresh tokens are single use, so each server process
  gives every request holding the same one a single result, kept in memory for 30
  seconds (at most 500). **Separate instances do not share it:** run one instance
  or use sticky sessions, otherwise parallel requests split across instances can
  still sign the user out.
- **Request bodies.** Hosted requests are limited to 10 MB and must declare a
  length: larger ones get 413, chunked ones 411. Each body is buffered in memory
  before sign-in is checked. Self-host accepts up to 1 GB. A runtime image must
  include `next.config.ts` and `lib/auth/body-limit.ts`, or Next.js cuts bodies
  off at 10 MB without an error.
- **Projects.** The `anseo_project` cookie is kept only while it names a project
  the API returns for the signed-in user. Signing in, signing out and switching
  organization drop it. A change sent while the cookie names a project the user
  can no longer see is refused with 409 `project_unavailable`.
- **Organizations.** A user in several organizations chooses one at
  `/select-organization`, which re-authenticates through AuthKit.
- **No workspace.** A signed-in identity that the API does not know sees
  `/no-workspace`. Nothing is created automatically. When
  `ANSEO_SELF_SERVE_PROVISIONING` is on, the page offers "Create workspace",
  which calls `POST /v1/workspaces` through `POST /api/workspaces`; when it is
  off or unset, the page offers no such action.
- **Sign out.** `POST /logout` from this origin ends the session at WorkOS.
  There is no `GET`.
- **Invitations.** `/invite?invitation_token=...` starts AuthKit sign-in with
  the invitation.
- **Cross-origin requests.** Every mutating route requires proof of same origin
  (`Origin` or `Sec-Fetch-Site`).

## Not available when hosted

Site analytics, setup (including provider API keys and ClickHouse), the plugin
marketplace and installer, hallucination review, the developer overview,
per-tool MCP call logs, crawler ingest, and the source-connection panel on
Crawlers. The navigation does not offer them. Settings shows only Projects,
Providers and Brand, and onboarding skips the deployment step. The `anseo` CLI
drives a self-host install, so the Overview page (including its CLI card), the
onboarding steps and the command palette show no CLI command when hosted.

**Hosted customers cannot manage provider keys, analytics model keys or billing
from the dashboard UI.** The dashboard has no screen for any of the three. The
existing API endpoints for them still enforce the user's role, so they remain
usable by API clients according to that role.

## Turnstile does not gate account creation

`/signup` verifies a Cloudflare Turnstile token on the server before it starts
AuthKit sign-up. The answer must name this application's host (from the
redirect URI) and the widget's `signup` action, so the widget's allowed
hostnames must include that host. It is a speed bump for this entry point only: **the WorkOS
hosted sign-in page can itself offer sign-up**, so an account can be created
without passing Turnstile. To close that, disable self-service sign-up in WorkOS
(invitation only) or enable WorkOS's own bot protection.

## Test overrides

For local mocks only:

| Variable | Effect |
|---|---|
| `WORKOS_API_HOSTNAME`, `WORKOS_API_HTTPS`, `WORKOS_API_PORT` | Where the SDK finds WorkOS, including the JWKS. |
| `WORKOS_ISSUER` | Expected token issuer. |
| `TURNSTILE_SITEVERIFY_URL` | Where tokens are verified. |

A server with `NODE_ENV=production` (`next build` / `next start`) refuses to
start if the WorkOS host is not `api.workos.com` over https on 443, or if
`TURNSTILE_SITEVERIFY_URL` is set; the verification code also ignores that
variable in production. Outside production, overrides must point at loopback.
`WORKOS_ISSUER` is not restricted: set it only to the issuer your WorkOS
environment actually uses.

## Tests

From `apps/web`:

```bash
pnpm test               # unit and component tests, including the hosted ones
pnpm test:e2e:hosted    # browser walkthrough against the local mock stack
pnpm test:e2e:real-api  # against a real API built with --features workos
```

`test:e2e:real-api` needs `DATABASE_URL` (a migrated, disposable database),
`psql`, and `ANSEO_API_BIN` pointing at an `anseo-api` built with
`--features workos`.

## Workspace provisioning: deleted users, memberships and unknown roles (Story 66.6)

- **Deleted users (`user.deleted`).** The WorkOS webhook receiver (`POST /v1/webhooks/workos`) records every `user.deleted` event, whether or not an operator is mapped to the WorkOS user id. In one transaction it:
  1. takes the user lock, `pg_advisory_xact_lock(hashtextextended(<WorkOS user id>, 66006))`, the same lock every provisioning write takes;
  2. writes a tombstone to `workos_deleted_users`: the WorkOS user id and the time of the first recording. A later event for the same user keeps the first row;
  3. sets `deactivated_at` on an operator already mapped to that WorkOS user id, if it is still active, and revokes that operator's stored sessions. The operator row, its memberships and its roles are kept, and an earlier deactivation time is not changed;
  4. marks the event processed, with one of the outcomes `user_tombstoned_unmapped`, `user_already_tombstoned`, `operator_deactivated` or `operator_already_deactivated`.

  All four commit together. If anything fails, nothing is written, the event stays unprocessed and WorkOS delivers it again. A redelivery of a processed event is answered as a duplicate and changes nothing. The lock, the tombstone and the deactivation are one function, `record_deleted_user_in_tx` in `crates/storage/src/repositories/workspace_provisioning.rs`; no other code deactivates an operator for a deleted WorkOS user. The receiver adds the session revocation and the event record in the same transaction.

  The receiver runs as the API's runtime database role. For `user.deleted` it needs `SELECT` and `UPDATE` on `operators` and `operator_sessions`, `SELECT`, `INSERT` and `UPDATE` on `workos_webhook_events`, and `SELECT` and `INSERT` on `workos_deleted_users`. The tombstone migration grants the last one to an existing runtime role that can update `operators`; the runtime-role grants in `docs/runbooks/workos-legacy-auth-migration.md`, section 1.1, cover all of them.

  `POST /v1/workspaces` answers 403 `account_deactivated` before it calls WorkOS in two cases: a tombstone exists and no operator is mapped, or the mapped operator is deactivated. No operator is created, no stored membership is applied and no WorkOS organization is created. The answer does not depend on WorkOS: it is the same when WorkOS no longer knows the user, reports an unverified email or cannot be reached. Both checks read only the rows of the WorkOS user id in the caller's own verified access token, so they say nothing about any other account. They come after the credential checks, the switch, the rate limits and the Turnstile check. The write paths check the tombstone and the deactivation again under the user lock, so a deletion and a provisioning for the same user cannot interleave:
  - the deletion commits first: the provisioning that waited on the lock finds the tombstone and writes nothing (403 `account_deactivated`). A request that was already past the first check may have created the user's WorkOS organization by then. No database transaction is held across the WorkOS calls, so this cannot be prevented; instead the refused request deletes that organization in WorkOS (`DELETE /organizations/<id>`) before it answers. It deletes only an organization it created itself in this same request, and only while no workspace is bound to it. An organization found from an earlier attempt is never deleted;
  - the provisioning commits first: the deletion that waited on the lock deactivates the new operator and records the tombstone. The workspace is kept. Later requests get 403 `account_deactivated`.

  A request can also fail after it created the WorkOS organization and before the locked write, for example when WorkOS does not create the owner membership. It then reads the user's standing under the user lock:
  - the user was deleted or deactivated meanwhile: the request deletes the organization it created, under the same two limits as above, and answers 403 `account_deactivated`. A retry is refused before WorkOS is called;
  - otherwise: the request answers 503 `service_unavailable` and the organization is kept on purpose. A retry finds it by its external id (`anseo-selfserve:<WorkOS user id>`) and goes on from there. If the user never returns, that organization stays in WorkOS, empty and with no workspace.

  The deletion in WorkOS is best effort. If WorkOS refuses it or cannot be reached, the request is still refused with 403, nothing is written, and the API logs the warning `provisioning.workos_organization_cleanup_failed` with the WorkOS user id and organization id. That organization is empty and has no workspace; delete it in the WorkOS dashboard. A successful deletion is logged as `provisioning.workos_organization_discarded`.

  **Memberships of a deleted user.** A deleted user is never given a role and never has one changed. Every removal still reaches them. The rule is in one place, `apply_role` in `crates/storage/src/repositories/workos_memberships.rs`, which the webhook receiver and the worker sweep both end in:
  - a membership event for a tombstoned user that has no operator is stored and nothing else (webhook outcome `membership_recorded_unmapped`);
  - if an operator is mapped and the stored memberships name a role, that role is not written. The role the operator already holds stays as it is, unless a removal is waiting: the webhook outcome is `membership_not_applied_user_deleted`, and the worker sweep logs `email.membership_not_applied_user_deleted` and does not count the member;
  - a removal applies as for anyone. When no stored membership is active with a known role, a deleted or inactive membership removes the role (webhook outcome `membership_removed`). When one membership is deleted or inactive and has not been applied yet while another one is active, the role is removed too: the role the user holds is older than that removal, and the grant that would replace it is withheld. A deleted membership removes the user's brand grants in that organization, once per membership id, as for anyone;
  - an event whose role slug is not an Anseo role says nothing about the role, for a deleted user as for anyone: the webhook outcome is `membership_role_unknown`, the warning `workos_webhook.unknown_role` is logged, and nothing changes.

  One case depends on the delivery order, and only for a deleted user: a suspension that WorkOS itself has already replaced by a later event of the same membership. It removes the role if it arrives before that later event, and is ignored if it arrives after it. In neither order is a role given.
- **Provisioning and membership events.** `POST /v1/workspaces` never writes a role itself. It hands each WorkOS membership it read from the WorkOS API to the same function the webhook receiver uses for an event (`receive_event` in `workos_memberships.rs`): the membership is stored in `workos_memberships`, and the role is then whatever the stored memberships of that user and organization say. This holds for the owner of a new workspace and for an invited user who joins an existing organization.
  - **The time of that state (T)** is the API clock before the API reads WorkOS, minus a safety margin of 30 seconds (`SEEN_AT_SAFETY_MARGIN_SECS` in `crates/storage/src/repositories/workspace_provisioning.rs`). It is not the time of the write. A membership event created before T is older than the state and loses against it. An event created after T is newer and wins, by the usual rules. The current time is not used: it would make a real change that WorkOS made during the request look old, and that change would be lost.
  - **Two clocks.** T comes from the clock of the API host, and event times come from the clock of WorkOS. The API host must run a synchronized clock (for example NTP).
    - API clock ahead of WorkOS: a real change made in WorkOS shortly after the read (a suspension, a lower role) can look older than the state and be ignored. If WorkOS sends no later event for that membership, the user keeps the old role. The margin covers a difference of up to 30 seconds; a larger one is not covered. A deletion is not affected: it wins at any time.
    - API clock behind WorkOS: a stale event can win until the later event arrives, or requests answer 503 until the API clock has passed the stored event. No change is lost.
  - **The margin is a chosen figure, not a measured one.** This repository does not know how far the two clocks differ in practice. A larger margin lets more stale events win for a while and makes the 503 below last longer; a smaller one loses a real change at a smaller clock difference. Because of the margin, an event that WorkOS created up to 30 seconds before the read counts as newer than the state and wins against it, also when it is stale.
  - **The event for the new owner.** The code expects an `organization_membership.created` event for the membership that provisioning creates. This repository does not know which role slug that event carries or whether it arrives before or after the provisioning transaction commits, so every order is safe. Before the workspace exists, the event is only stored (outcome `membership_recorded_unmapped`), and provisioning then meets it in the stored rows. After it, the event is handled as usual. With the worker sweep at any point in between, the result is the same: one role, `owner`, and one stored membership. An event with a slug that is not an Anseo role changes nothing. An event with the slug `owner` changes nothing but the stored event time. An event that is older than the state provisioning read is ignored, whatever its role.
  - **A real later change.** An event created after the moment above that names another known role, a suspension or a deletion is a change made in WorkOS, and it is applied: after provisioning, the owner gets that role or loses the role. If such an event is already stored when provisioning writes, provisioning writes nothing at all (no workspace is committed without its creator as `owner`, and no operator without a role), logs `provisioning.superseded`, and answers 503 `service_unavailable`. A later request reads WorkOS again. It succeeds when its own T is later than the stored event (for an event created just before the first request: about 30 seconds later), or as soon as an event that gives `owner` for that membership has arrived. After a stored suspension the later request answers 403 `membership_removed`, because WorkOS then lists the membership as not active. An event of exactly the time T counts as later when the tie rules of the membership module rank it higher: `admin` (or any other known role) wins over `owner`, and a suspension wins over both, so a suspension at exactly T removes the role after provisioning and gives 503 before it.
  - **A retry can set the role back to `owner` in WorkOS.** When the user's membership in their own, not yet created workspace is active with another role (someone lowered it in WorkOS), the request sets it to `owner` in WorkOS (`PUT /user_management/organization_memberships/<id>`) before it writes. It does so also when the request then answers 503. This follows "the creator is the owner" and is a product decision, not a technical need. It applies only to the WorkOS organization with the user's own external id, and only while no workspace is bound to it.
  - **The answer to "create membership".** The API accepts it only when it shows an active membership of this organization with the role `owner`. Otherwise it lists the user's memberships once. If they show no active owner membership either, the request answers 503 `service_unavailable` and writes nothing; the next request starts from the membership WorkOS lists (409 `invitation_pending` for a pending one, 403 `membership_removed` for an inactive one, and an active one with another role is set to `owner`).
  - **What stays open.** A stale event that WorkOS created between T and the read (during the request, or in the 30 seconds before it) can be applied for a while. The code relies on WorkOS having a later event for the change that made it stale; that event replaces it when it is delivered.
  - **Not verified against the real WorkOS API.** Two assumptions of this code: that WorkOS sends a later event for every later change of a membership, and that the answer to "create membership" carries `id`, `organization_id`, `status` and `role.slug`. The role slug and the arrival time of the owner event are not known either (see above). The tests use a local fake.
- **Lock order.** Two advisory locks exist: the user lock above, and the membership lock (`hashtextextended('<WorkOS user id>:<WorkOS organization id>', 663)`) that serializes the changes to one member of one organization. A transaction takes the user lock first and only then membership locks of that same user. `user.deleted` takes the user lock alone. The webhook's membership handler and the worker sweep take the user lock and then one membership lock. Provisioning takes the user lock and then one membership lock for each organization the user gets a role in. Every holder of a membership lock therefore holds the user lock of the same user, so no two transactions can wait for each other. The order is described in `crates/storage/src/repositories/workos_sync.rs`. Product code takes the membership lock in one place only, behind `receive_event` and `apply_stored` in `workos_memberships.rs`, and that place takes the user lock first.
- **Unknown WorkOS role.** Only the known role names (`owner`, `admin`, `billing`, `operator`, `viewer`) are mapped. The access-token check, provisioning, the webhook receiver and the worker sweep read one list (`KNOWN_ROLES` in `crates/storage/src/repositories/workos_memberships.rs`), and a test fails if it differs from the `org_role` database type. An active membership with an unknown or missing role is skipped with a warning and never removes or changes a role the member already has. The warning is `workspace_provisioning.unknown_role` in provisioning, `workos_webhook.unknown_role` in the webhook receiver and `email.membership_unknown_role` in the worker sweep. In provisioning, if every active membership has an unknown role, the request is refused with 403 `unknown_role` and nothing is written.
- **`session.revoked`.** Access tokens are verified statelessly, so the access token of a revoked session stays valid until it expires. This is accepted on one condition: the WorkOS access-token duration is at most 10 minutes.
  - **Figure.** The WorkOS default is 5 minutes. This repository does not set or override it: the API only checks the `exp` claim of each token.
  - **Where it is configured.** WorkOS dashboard, Applications > Sessions, "Access token duration".
  - **Sources.** <https://workos.com/docs/authkit/sessions> (the dashboard setting) and <https://workos.com/blog/session-management-for-frontend-apps-with-authkit> (the 5-minute default).
  - **Clock skew.** The API accepts a token for up to 60 seconds after its `exp` (`CLOCK_SKEW_SECS` in `crates/authn/src/workos.rs`). The worst case after a revocation is therefore the configured duration plus 60 seconds: 6 minutes at the default, 11 minutes at the 10-minute limit.
  - **Before launch.** The operator must open the WorkOS dashboard and confirm that "Access token duration" for the production application is 10 minutes or less. The value there has not been checked from this repository.
