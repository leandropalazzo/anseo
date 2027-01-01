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
  - the deletion commits first: the provisioning that waited on the lock finds the tombstone and writes nothing (403 `account_deactivated`). A request that was already past the first check may have created the user's WorkOS organization by then. No database transaction is held across the WorkOS calls, so this cannot be prevented; instead the refused request deletes that organization in WorkOS (`DELETE /organizations/<id>`) before it answers. It deletes only an organization it created itself in this same request (the answer to its own creation call showed it), and only while no workspace is bound to it. Any other organization is never deleted: one left by an earlier attempt, one created by a concurrent request, or one this request created without getting the answer. The request names it in the warning `provisioning.workos_organization_left` instead (see below);
  - the provisioning commits first: the deletion that waited on the lock deactivates the new operator and records the tombstone. The workspace is kept. Later requests get 403 `account_deactivated`.

  A request can also stop after it created the WorkOS organization and before the locked write, for example when WorkOS does not create the owner membership. It then reads the user's standing under the user lock:
  - the user was deleted or deactivated meanwhile (a tombstone or a deactivated operator is stored): the request deletes the organization it created, under the same two limits as above, and answers 403 `account_deactivated`. A retry is refused before WorkOS is called;
  - no such row is stored, and the request stopped because WorkOS gave no owner membership (the creation or the role change failed or did not show an active owner, and the list of memberships shows none either): the request reads the user from WorkOS once more. If WorkOS answers that it does not know the user (404), the user was deleted in WorkOS and the `user.deleted` event has not arrived yet. The request deletes the organization it created, under the same two limits, and answers 401 `auth_invalid`. That is the answer every caller gets whom WorkOS does not know at the first user lookup, so it is also what the next requests of this caller get until the event arrives; after the event they get 403 `account_deactivated`. The 401 says nothing new to the caller: it is about the user id in their own token. No tombstone is written from this answer; only the event writes one. Only the 404 counts. If the read fails in any other way, or WorkOS still knows the user, the organization is kept and the answer is 503 `service_unavailable`;
  - in every other case: the request answers 503 `service_unavailable` (or the refusal that stopped it) and the organization is kept on purpose. A later request of the same user that gets as far as this step finds the organization by its external id (`anseo-selfserve:<WorkOS user id>`) and goes on from there. A later request does not get that far when it is refused earlier, for example with 401 or 403 because the user was deleted in WorkOS meanwhile, or when it joins the user to an organization that invited them. Nothing in Anseo deletes the organization then.

  The deletion in WorkOS is best effort. If WorkOS refuses it or gives no answer, the request is still refused with the same answer (403 or 401), nothing is written, and the API logs the warning `provisioning.workos_organization_cleanup_failed` with the fields `workos_user_id` and `workos_org_id`. No workspace was bound to the organization just before the attempt. It may still be there, or be gone when only the answer was lost. Follow the steps "What to do with such a warning" below; do not delete it without them. Otherwise the API logs `provisioning.workos_organization_discarded`, with the same two fields. It does so after a success status and after a 404 ("already gone"), and does not read the organization back.

  **Organizations left in WorkOS: `provisioning.workos_organization_left`.** Every request that goes on to create the user's own workspace ends in one function, which decides what becomes of the WorkOS organization (`OwnWorkspace::settle` in `apps/api/src/routes/workspaces.rs`). It writes this warning, at most once per request, when the request leaves in WorkOS an organization, or possibly one, that no workspace is known to be bound to, and did not try to delete it. The one exception is a refused request that only found the organization (below the table). The fields are `workos_user_id`, `created_by_request`, `reason` and `workos_org_id`. With the reason `creation_unanswered` the organization id is not known, and the warning carries `external_id` instead. No token and no email address is in it. The reasons:

  | `reason` | `created_by_request` | Meaning |
  |---|---|---|
  | `request_failed` | `true` | This request created the organization and was refused (for example: WorkOS gave no owner membership, the locked write answered `provisioning.superseded`, or the database failed). Nothing says that the user is gone. |
  | `creation_unconfirmed` | `false` | WorkOS had no organization when the request looked, the creation call gave no usable answer, and the organization was there afterwards. Either this request created it and the answer was lost, or a concurrent request of the same user created it. The request was refused. |
  | `creation_unanswered` | `false` | WorkOS had no organization when the request looked, the creation call gave no usable answer, and the lookup after it failed or found nothing. An organization may exist in WorkOS. The request answered 503. The warning carries `external_id` (`anseo-selfserve:<WorkOS user id>`) and no `workos_org_id`. |
  | `workspace_elsewhere` | `true` or `false` | The request ended with 200 for another workspace: while it ran, another request of the same user joined them to an organization that had invited them. The user's own organization, which this request created or found, has no workspace, and no later request will bind one to it. |
  | `not_created_by_request` | `false` | The caller is deleted, deactivated or unknown to WorkOS, and the organization is not known to be created by this request, so it was not deleted. |
  | `binding_unknown` | `true` or `false` | The database could not say whether a workspace is bound to the organization, so it was kept, also when the request would otherwise have deleted it. It can follow a 201 or a 200, when the database fails just after the commit; the workspace is then bound, and step 3 below finds it. |

  Nothing is logged when a workspace is bound to the organization. A refused request that found the organization (WorkOS had it before the request looked) logs nothing as long as nothing says that the caller is gone, so that a retry that fails again does not repeat the warning.

  **What no warning covers.** When the API process stops during a request (a crash, a kill, a restart) after WorkOS created the organization, nothing is logged. The same holds when the request itself panics because of a bug in the API. A restart that waits for open connections can have this effect too: it does not wait for a request whose caller has closed the connection. Such an organization can only be found from the WorkOS side: its external id starts with `anseo-selfserve:` and no row of `organizations` has its id in `workos_org_id`. The same steps below apply to it; the WorkOS user id is the external id without `anseo-selfserve:`. A caller who closes the connection does not cut the request off: from the first look for the organization on, the request runs to its end in a task of its own. A request that joins a user to an inviting organization does not look at the user's own organization, so it does not log one that an earlier failed request left; the warning of that earlier request is the only record.

  **What to do with such a warning.** The steps are the same for `provisioning.workos_organization_left` with every reason and for `provisioning.workos_organization_cleanup_failed`. Keep their order: a user can try again between any two of them. Run the queries on the primary database, not on a replica: a replica can lack a workspace that was just committed.

  1. **Find the organization in WorkOS**, by the `workos_org_id` of the warning. With the reason `creation_unanswered` the warning has no organization id: look for the organization with the `external_id` of the warning and take its organization id. If WorkOS has no such organization, there is nothing to delete; stop. With `creation_unanswered` look once more a quarter of an hour later, in case WorkOS finished the creation late.
  2. **Find out whether a request can still bind it.** Do this before step 3, never after it.
     1. `SELECT id, deactivated_at FROM operators WHERE workos_user_id = '<workos_user_id>'`. If there is a row, no request can bind the organization from now on: a new workspace and its operator are committed together, and a user who has an operator, active or not, never gets another workspace from a request. Go to step 3.
     2. No row: `SELECT deleted_at FROM workos_deleted_users WHERE workos_user_id = '<workos_user_id>'`. If there is a row, every write for this user is refused from now on. Go to step 3.
     3. No row in either: look the user up in WorkOS by the user id.
        - **WorkOS no longer has the user.** The `user.deleted` event has not been recorded yet, and a request that is still running can commit a workspace. Do not delete the organization yet. Start step 2 again when the event has been recorded. If it never is, wait one hour from the moment you saw that the user is gone, then go to step 3. New requests of this user are refused with 401, and a request runs for minutes at most.
        - **WorkOS still has the user.** Do not delete the organization; stop. A request of this user can bind it at any moment. This is also so while their requests are refused (for example 403 `membership_removed` or 409 `invitation_pending`), because that ends when the membership or the invitation changes in WorkOS. Note the organization and run these steps again later: they come to an end when the user has an operator or is deleted. If the user joined another organization, the operator row is there and the steps lead to the deletion.
  3. **Right before every deletion**, also when you ran it earlier: `SELECT id FROM organizations WHERE workos_org_id = '<organization id>'`.
     - There is a row: stop. The organization has a workspace. Never delete it.
     - There is no row: delete the organization in the WorkOS dashboard now. If anything comes between this query and the deletion, run the query again first.

  One case stays open. After WorkOS alone said "no such user" (no tombstone is stored yet), a concurrent request of the same user that already holds its owner membership can still commit its workspace, bound to the organization that was just deleted in WorkOS. The user is deleted in WorkOS in that case, so the `user.deleted` event deactivates the operator when it arrives. The workspace row stays, with no member who can sign in.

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
    - API clock behind WorkOS: a stale event can win until the later event arrives, or requests answer 503 until the API clock is more than 30 seconds (the margin) past the time of the stored event. No change is lost.
  - **The margin is a chosen figure, not a measured one.** This repository does not know how far the two clocks differ in practice. A larger margin lets more stale events win for a while and makes the 503 below last longer; a smaller one loses a real change at a smaller clock difference. Because of the margin, an event that WorkOS created up to 30 seconds before the read counts as newer than the state and wins against it, also when it is stale.
  - **What the margin does to a user who joins.** A stale event inside the margin can give a joining user a HIGHER role than WorkOS shows at that moment. Example: at 11:59:50 someone makes a user `admin` of an organization in WorkOS, and at 12:00:00 lowers them to `viewer`. At 12:00:10 the user, who has no operator in Anseo yet, calls `POST /v1/workspaces` and is joined to the organization. WorkOS lists `viewer`. The `admin` event of 11:59:50 has already arrived and is stored, and the `viewer` event has not arrived. T is 11:59:40, the `admin` event is later than T, so it wins: the user gets `admin`. When the `viewer` event arrives, the role becomes `viewer`. If WorkOS never delivers that event, the user stays `admin` until the membership changes in WorkOS again. The same holds for a stale event created during the request. Without the margin (T is the time of the read) the listed `viewer` would win in this example, but a real change made just after the read would be lost whenever the API clock is ahead of the WorkOS clock. Which of the two is preferred is a product decision; the code implements the margin.
  - **The event for the new owner.** The code expects an `organization_membership.created` event for the membership that provisioning creates. This repository does not know which role slug that event carries or whether it arrives before or after the provisioning transaction commits, so every order is safe. Before the workspace exists, the event is only stored (outcome `membership_recorded_unmapped`), and provisioning then meets it in the stored rows. After it, the event is handled as usual. With the worker sweep at any point in between, the result is the same: one role, `owner`, and one stored membership. An event with a slug that is not an Anseo role changes nothing. An event with the slug `owner` changes nothing but the stored event time. An event that is older than the state provisioning read is ignored, whatever its role.
  - **A real later change.** An event created after the moment above that names another known role, a suspension or a deletion is a change made in WorkOS, and it is applied: after provisioning, the owner gets that role or loses the role. If such an event is already stored when provisioning writes, provisioning writes nothing at all (no workspace is committed without its creator as `owner`, and no operator without a role), logs `provisioning.superseded`, and answers 503 `service_unavailable`. A later request reads WorkOS again. What it answers depends on what WorkOS lists by then. If WorkOS lists the membership as active with the role `owner` (the stored event was stale, or the request set the role back, see below), the request succeeds when its own T is later than the stored event, that is when the API clock is more than 30 seconds past the time of that event, or as soon as an event that gives `owner` for that membership has arrived; until then it answers 503 again. This includes a stored suspension that is stale: 503 at first, and later 201. If WorkOS lists the membership as inactive (the suspension is real), the request answers 403 `membership_removed`. If WorkOS lists it as active with another role, the request sets it back to `owner` first (next point). An event of exactly the time T counts as later when the tie rules of the membership module rank it higher: `admin` (or any other known role) wins over `owner`, and a suspension wins over both, so a suspension at exactly T removes the role after provisioning and gives 503 before it.
  - **A retry can set the role back to `owner` in WorkOS.** When the user's membership in their own, not yet created workspace is active with another role (someone lowered it in WorkOS), the request sets it to `owner` in WorkOS (`PUT /user_management/organization_memberships/<id>`) before it writes. The answer to that call counts only when it shows an active membership of this user in this organization with the role `owner`; otherwise the API lists the user's memberships once, and if they show no active owner membership the request answers 503 `service_unavailable` and writes nothing. The role is set in WorkOS also when the request then answers 503. This follows "the creator is the owner" and is a product decision, not a technical need. It applies only to the WorkOS organization with the user's own external id, and only while no workspace is bound to it.
  - **The answer to "create membership".** The API accepts it only when it shows an active membership of this user in this organization with the role `owner`. Otherwise it lists the user's memberships once. If they show no active owner membership either, the request answers 503 `service_unavailable` and writes nothing; the next request starts from the membership WorkOS lists (409 `invitation_pending` for a pending one, 403 `membership_removed` for an inactive one, and an active one with another role is set to `owner`).
  - **Answers of WorkOS are checked.** The API uses an answer only for what the answer says itself. A user answer must carry the user id that was asked for, every listed membership that user id, every listed invitation the email address that was asked for (compared without regard to ASCII case), and an organization answer the external id that was asked for. An answer about something else counts as a failed call: `provisioning.workos_failed` is logged, and the request answers 503 `service_unavailable` with nothing written. The creation of the organization is the one exception. An answer to it without the external id that was sent is logged in the same way, and the API then looks the organization up by its external id. If it finds it, the request goes on and can end with 201, but the organization does not count as created by this request.
  - **What stays open.** A stale event that WorkOS created between T and the read (during the request, or in the 30 seconds before it) is applied until the later event arrives. For a joining user that can be a higher role than WorkOS shows (see the example above), or no role. The code relies on WorkOS sending a later event for the change that made it stale; that event replaces it when it is delivered. If WorkOS never sends it, the stale role stays until the membership changes in WorkOS again.
  - **Before sign-ups open.** Do these five things before `ANSEO_SELF_SERVE_PROVISIONING` is switched on for real users:
    1. **Try the full flow against a real WorkOS environment**, with the API built with `--features workos` and the switch on. This has never been done from this repository. Go through the table "Expected results" below and compare the result of EVERY step with it. Looking for 503 is not enough: a wrong assumption about WorkOS can also show as 401, as 403, as a 201 for a user who should have joined another organization, or not at all. The table "What a wrong assumption looks like" below says which.
    2. **Access-token duration.** Confirm in the WorkOS dashboard that it is 10 minutes or less (see `session.revoked` below).
    3. **Role slugs.** Create `owner`, `admin`, `billing`, `operator` and `viewer` in WorkOS (`docs/runbooks/workos-legacy-auth-migration.md`, section 1.2).
    4. **Client address headers.** Set `ANSEO_CLIENT_IP_HEADER` and `ANSEO_TRUSTED_PROXIES` on the API and `ANSEO_WEB_CLIENT_IP_SOURCE_HEADER` on `apps/web`, as the runbook's section on self-serve workspace creation says. Without them no per-address limit applies. The source header must be one that the hosting platform sets itself, so that a client cannot send its own value.
    5. **Clock.** The API host runs a synchronized clock (see "Two clocks" above).

    **Expected results.** Send every request with a new Turnstile token: a token works once.

    | Step | Expected result |
    |---|---|
    | A new user without any invitation creates a workspace | 201, `role` `owner`. One row in `organizations` has the `workos_organization_id` of the answer in `workos_org_id`. In WorkOS the organization has the external id `anseo-selfserve:<WorkOS user id>`, and the user is its only member, active, with the role `owner` |
    | The same user sends the request again a few minutes later | 200 with the same `org_id`, and `role` still `owner`. No second organization in WorkOS |
    | A retry finds what an earlier attempt left. In WorkOS, create an organization with the external id `anseo-selfserve:<id of another new user>` and add that user to it with the role `viewer`. Wait two minutes (an event younger than the margin of 30 seconds gives 503). Then the user creates a workspace | 201, `role` `owner`, and `workos_organization_id` is the organization you created. WorkOS now shows the role `owner`. No second organization in WorkOS |
    | A user with an open invitation to an organization that has a workspace, who has not accepted it | 409 `invitation_pending`. No new organization in WorkOS |
    | The same user after accepting the invitation | 200 with the `org_id` of the inviting workspace and the invited role. No new organization in WorkOS |
    | Another invited user accepts, and is removed from the organization in WorkOS before their first request | 403 `membership_removed`. No new organization in WorkOS |
    | Another invited user accepts, and their membership is deactivated in WorkOS before their first request | 403 `membership_removed`. No new organization in WorkOS |
    | The role of a member is changed in WorkOS to another Anseo role | `SELECT event_type, outcome FROM workos_webhook_events ORDER BY received_at DESC LIMIT 5` shows `organization_membership.updated` with `membership_synced`, and the member's repeated request answers 200 with the new `role` |
    | A user with a workspace is deleted in WorkOS. Use an access token issued before the deletion that has not expired (an expired one gives 401) | 401 `auth_invalid` until the `user.deleted` event is recorded (that can be too short to see), then 403 `account_deactivated`. The event has the outcome `operator_deactivated` |

    Three things cannot be seen in these steps. Check them in another way:
    - Paging: read a WorkOS list that holds two entries with `limit=1` and see that `list_metadata.after` has a value. It decides whether entries beyond the first 100 are read.
    - The deletion of an organization: the API makes that call only when a user disappears during their own request. At the first `provisioning.workos_organization_discarded` in the log, look in WorkOS whether the organization is really gone.
    - Points 2, 3, 4 and 8 of the list "Not verified against the real WorkOS API" depend on timing. A flow that looks right does not prove them.

    **What a wrong assumption looks like.** The number is the point in the list "Not verified against the real WorkOS API" below. "Fails closed" means that nobody gets a workspace, a role or access that they should not have. Where it says **no**, the caller gets a normal answer and the log shows no failure: only the comparison with the expected result finds it.

    | Point | Wrong assumption | What the caller gets | What the log shows | Fails closed |
    |---|---|---|---|---|
    | 1 | Path of `get_user` | 401 `auth_invalid` for everyone, also for users who have a workspace | nothing | yes |
    | 1 | Path of `list_memberships`, `list_invitations`, `create_membership` or `update_membership` | 503 for every request that makes the call | `provisioning.workos_failed`, `status` 404 | yes |
    | 1 | Path of `create_organization` | 503 for every new user | `provisioning.workos_failed`, `status` 404, and `provisioning.workos_organization_left`, `creation_unanswered` | yes |
    | 1 | Path of `get_organization` | a new user gets 201 as expected. A retry does not find the organization of the earlier attempt: 503 when WorkOS refuses the second creation, 201 with a second organization when it does not | for the 503: `provisioning.workos_failed` for `create_organization`, and `creation_unanswered`. Otherwise nothing | yes, but a second organization can stay |
    | 1 | Path of `delete_organization` | the refusal as usual (401 or 403) | `provisioning.workos_organization_discarded`, although the organization is still there | yes |
    | 1 | Name of a field the code cannot do without: `data`; `id` and `email` of a user; `id` of an organization; `email` and `state` of an invitation; the four fields of point 5 | 503 for every request that reads such an answer | `provisioning.workos_failed` with the success status and a decoding `error` | yes |
    | 1 | Name of `email_verified` | 403 `email_not_verified` for everyone, also for users who have a workspace | nothing | yes |
    | 1 | Name of `external_id` in an organization answer | 503 for every new user when both answers (lookup and creation) lack it. When only the lookup lacks it, a new user gets 201 and a retry 503. When only the creation lacks it, 201 | `provisioning.workos_failed` without `status`, for `get_organization` or `create_organization` | yes |
    | 1 | Name of `name` in the creation body | 503 for every new user if WorkOS refuses the call. If it accepts it, 201, and the organization has no or another name in WorkOS | `provisioning.workos_failed` for `create_organization`, and `creation_unanswered`, with the 503 | yes |
    | 1 | Name of `external_id` in the creation body | 503 for every new user. If WorkOS ignores the unknown field, every attempt leaves an organization WITHOUT external id in WorkOS, which the steps above cannot find | `provisioning.workos_failed` for `create_organization`, and `creation_unanswered` | yes |
    | 1 | Name of `role_slug` in a request body | 503 for every new user | `provisioning.workos_failed` only if WorkOS refuses the call. If it ignores the field, only `request_failed` for the first request | yes |
    | 1 | `user_id` or `email` as the filter of a list | 503 as soon as the list holds an entry of somebody else | `provisioning.workos_failed` without `status` | yes |
    | 1 | `statuses[]` as the filter of the membership list | if WorkOS then lists active memberships only: a user whose membership is inactive, and who has no accepted invitation, gets **201 and a workspace of their own** instead of 403 | nothing | **no** |
    | 1 | Name of `list_metadata.after` | **only the first 100 entries of a list are read, without an error.** A membership or an invitation beyond them is not seen | nothing | **no** |
    | 1 | `after` as the query parameter | 503 for a user with more than 100 entries | `provisioning.workos_listing_too_long` | yes |
    | 1 | Membership status `active` | an invited user gets 403 `membership_removed`. A new user gets 503, then 403 `membership_removed` | `request_failed` for the new user, no `provisioning.workos_failed` | yes |
    | 1 | Membership status `pending` | 403 `membership_removed` instead of 409 | nothing | yes |
    | 1 | Membership status `inactive` | no effect: every status but `active` and `pending` is treated as removed | nothing | yes |
    | 1 | Invitation state `pending` | **an invited user who has not accepted gets 201 and a workspace of their own** instead of 409 (unless WorkOS also lists a pending membership) | nothing unusual | **no** |
    | 1 | Invitation state `accepted` | **an invited user who was removed gets 201 and a workspace of their own** instead of 403 (unless WorkOS still lists the inactive membership) | nothing unusual | **no** |
    | 1 | Name of `organization_id` in an invitation | as for both states above: **201 and a workspace of their own**. An active membership still joins as expected | nothing unusual | **no** |
    | 1 | Name of `expires_at` or `accepted_user_id` in an invitation | 409 for an expired invitation that WorkOS still lists as `pending`; 403 for an invitation to the same address that another user accepted | nothing | yes |
    | 1 | Name of `first_name` or `last_name` | 201, but the workspace is named after the email domain when no name was sent, and the operator has no or half a display name | nothing | harmless |
    | 2 | An answer can lack a recent change | **the user joins with the role, or the membership, that WorkOS had before the change**, until a later event arrives | nothing | **no** |
    | 3 | An event shows another time than its `created_at` | **a role that is out of date**, until the next event | nothing | **no** |
    | 4 | WorkOS does not send an event for a change | **the old role stays** until the membership changes again | nothing | **no** |
    | 5 | `id`, `user_id`, `organization_id` or `status` of a membership | 503 | `provisioning.workos_failed` with the success status and a decoding `error` | yes |
    | 5 | `role.slug` of a membership | 403 `unknown_role` for an invited user. 503 for a new user. Another form of `role` (for example plain text) does not decode: 503 | `workspace_provisioning.unknown_role` for the invited user; for the new user only `request_failed` after the first request. `provisioning.workos_failed` only for a `role` of another form | yes |
    | 6 | The role change did not take effect | 503 when the answer shows it. If the answer shows `owner` wrongly, 201, and the role here differs from WorkOS until the next event | nothing | only if the answer shows it |
    | 7 | A member who is added again keeps the old membership id | 503 for a user without an operator, 403 `membership_removed` for one who has an operator | `provisioning.superseded` with the 503 | yes |
    | 8 | WorkOS creates a membership for a deleted user | **201 for a user who was deleted during the request**, until the `user.deleted` event deactivates the operator | `provisioning.completed`, as usual | **no** |
    | 9 | WorkOS gives another error than 404 for a deleted user | 503 instead of 401 until the event arrives. An organization created by a request that stops then is kept, not deleted | `provisioning.workos_failed` for `get_user`, and `request_failed` | yes |
    | 9 | WorkOS still answers 200 for a deleted user | **200 or 201 for the deleted user** until the event arrives or the token expires | nothing | **no** |
    | 9 | WorkOS answers 404 for a user who exists | 401. If it happens during a request, the organization that request created is deleted; the next request creates a new one | `provisioning.workos_organization_discarded` in that case | yes |
    | 10 | WorkOS does not send `user.deleted` | 401 from `POST /v1/workspaces`, never 403. **The operator is never deactivated** and stored sessions are not revoked; access tokens work on other routes until they expire | nothing | **no** |
    | 11 | External ids are not unique | 201 as usual. Two requests of one user at the same time can leave a second organization | `workspace_elsewhere`, or the reason of the request that was refused | yes |
    | 11 | An organization cannot be read by its external id | as for the path of `get_organization` when the answer is 404; 503 for every new user for any other error | `provisioning.workos_failed` for `get_organization`, except for a 404 | yes, as for that path |
    | 12 | A success status for a deletion does not mean that the organization is gone | the refusal as usual | `provisioning.workos_organization_discarded`, although the organization is still there | yes |
    | 13 | WorkOS returns the address of an invitation in another form | 503 for users with such an invitation | `provisioning.workos_failed` for `list_invitations`, without `status` | yes |
    | 14 | The `created` event of the new owner carries another Anseo role than `owner` | **201 with `owner`, and then that other role** when the event arrives after the workspace; 503 when it arrives before | `provisioning.superseded` with the 503 | **no** |

    Reading the log:
    - `provisioning.workos_failed` has the fields `operation`, `status` and `error`, and nothing about the user. `operation` names the call: `get_user`, `list_memberships`, `list_invitations`, `get_organization`, `create_organization`, `delete_organization`, `create_membership` or `update_membership`. `status` is missing when WorkOS gave no answer and when the answer was about something else.
    - A 404 is logged there for `list_memberships`, `list_invitations`, `create_organization`, `create_membership` and `update_membership`. For `get_user`, `get_organization` and `delete_organization` a 404 is a normal answer ("no such user", "no such organization", "already gone") and is not logged, so a wrong path of these three does not show there.
    - A single line for `create_membership` or `update_membership` can be harmless: the user or the membership was deleted in WorkOS during the request.
    - `provisioning.workos_listing_too_long` has the field `operation` only. It means that a list did not end after 20 pages; the request answers 503.

  - **Not verified against the real WorkOS API.** The tests use a local fake. Nothing below was checked against WorkOS from this repository:
    1. the paths, query parameters, request bodies and field names of every call in `apps/api/src/provisioning/workos_api.rs`, including the paging of lists by `list_metadata.after`, the membership statuses `active`, `inactive` and `pending`, and the invitation states;
    2. that an answer of the WorkOS API includes every change made before the request;
    3. that a membership event shows the membership as it was at the event's `created_at`;
    4. that WorkOS sends a later event for every later change of a membership;
    5. that a membership, in a list and in the answers to "create membership" and to the role change, carries `id`, `user_id`, `organization_id`, `status` and `role.slug`. Without one of the first four the answer does not decode and the request answers 503. Without `role.slug` an invited user gets 403 `unknown_role` and a new user 503;
    6. that a successful answer to the role change means the role is `owner`. The code does not rely on it: it reads the answer, and lists the memberships when the answer does not show it;
    7. that a membership that was deleted and added again gets a new id. A deleted membership id is final in the stored memberships;
    8. that WorkOS refuses to create a membership for a deleted user. If it did create one, a workspace could be committed for a user who is already deleted; the `user.deleted` event deactivates the operator when it arrives;
    9. that WorkOS answers 404 for a user it has deleted, and never for a user who still exists;
    10. that WorkOS sends `user.deleted` for every deleted user;
    11. that WorkOS keeps the external id of an organization unique, so that a second creation with the same external id fails, and that an organization can be read by its external id;
    12. that a success status for the deletion of an organization means it is gone;
    13. that WorkOS returns the email address of an invitation as it was asked for, apart from ASCII case;
    14. which role slug the `organization_membership.created` event for the new owner carries and when it arrives (see above; every order is handled).
- **Lock order.** Two advisory locks exist: the user lock above, and the membership lock (`hashtextextended('<WorkOS user id>:<WorkOS organization id>', 663)`) that serializes the changes to one member of one organization. A transaction takes the user lock first and only then membership locks of that same user. `user.deleted` takes the user lock alone. The webhook's membership handler and the worker sweep take the user lock and then one membership lock. Provisioning takes the user lock and then one membership lock for each organization the user gets a role in. Every holder of a membership lock therefore holds the user lock of the same user, so no two transactions can wait for each other. The order is described in `crates/storage/src/repositories/workos_sync.rs`. Product code takes the membership lock in one place only, behind `receive_event` and `apply_stored` in `workos_memberships.rs`, and that place takes the user lock first.
- **Unknown WorkOS role.** Only the known role names (`owner`, `admin`, `billing`, `operator`, `viewer`) are mapped. The access-token check, provisioning, the webhook receiver and the worker sweep read one list (`KNOWN_ROLES` in `crates/storage/src/repositories/workos_memberships.rs`), and a test fails if it differs from the `org_role` database type. An active membership with an unknown or missing role is skipped with a warning and never removes or changes a role the member already has. The warning is `workspace_provisioning.unknown_role` in provisioning, `workos_webhook.unknown_role` in the webhook receiver and `email.membership_unknown_role` in the worker sweep. In provisioning, if every active membership has an unknown role, the request is refused with 403 `unknown_role` and nothing is written.
- **`session.revoked`.** Access tokens are verified statelessly, so the access token of a revoked session stays valid until it expires. This is accepted on one condition: the WorkOS access-token duration is at most 10 minutes.
  - **Figure.** The WorkOS default is 5 minutes. This repository does not set or override it: the API only checks the `exp` claim of each token.
  - **Where it is configured.** WorkOS dashboard, Applications > Sessions, "Access token duration".
  - **Sources.** <https://workos.com/docs/authkit/sessions> (the dashboard setting) and <https://workos.com/blog/session-management-for-frontend-apps-with-authkit> (the 5-minute default).
  - **Clock skew.** The API accepts a token for up to 60 seconds after its `exp` (`CLOCK_SKEW_SECS` in `crates/authn/src/workos.rs`). The worst case after a revocation is therefore the configured duration plus 60 seconds: 6 minutes at the default, 11 minutes at the 10-minute limit.
  - **Before launch.** The operator must open the WorkOS dashboard and confirm that "Access token duration" for the production application is 10 minutes or less. The value there has not been checked from this repository.
