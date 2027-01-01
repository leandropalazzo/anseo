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

  All four commit together. If anything fails, none of the four is kept and the event stays unprocessed, so that WorkOS can deliver it again. A redelivery of a processed event is answered as a duplicate and changes nothing. The lock, the tombstone and the deactivation are one function, `record_deleted_user_in_tx` in `crates/storage/src/repositories/workspace_provisioning.rs`; no other code deactivates an operator for a deleted WorkOS user. The receiver adds the session revocation and the event record in the same transaction.

  The receiver runs as the API's runtime database role. For `user.deleted` it needs `SELECT` and `UPDATE` on `operators` and `operator_sessions`, `SELECT`, `INSERT` and `UPDATE` on `workos_webhook_events`, and `SELECT` and `INSERT` on `workos_deleted_users`. The tombstone migration grants the last one to an existing runtime role that can update `operators`; the runtime-role grants in `docs/runbooks/workos-legacy-auth-migration.md`, section 1.1, cover all of them.

  `POST /v1/workspaces` answers 403 `account_deactivated` before it calls WorkOS in two cases: a tombstone exists and no operator is mapped, or the mapped operator is deactivated. No operator is created, no stored membership is applied and no WorkOS organization is created. Once the access token is verified, the answer does not depend on the WorkOS API: it is the same when WorkOS no longer knows the user, reports an unverified email or answers with an error. Both checks read only the rows of the WorkOS user id in the caller's own verified access token, so they say nothing about any other account. They come after the credential checks, the switch, the rate limits, the check of the request body and the Turnstile check. The write paths check the tombstone and the deactivation again under the user lock, so a deletion and a provisioning for the same user cannot interleave:
  - the deletion commits first: the provisioning that waited on the lock finds the tombstone and writes nothing (403 `account_deactivated`). A request that was already past the first check may have created the user's WorkOS organization by then. No database transaction is held across the WorkOS calls, so this cannot be prevented; instead the refused request deletes that organization in WorkOS (`DELETE /organizations/<id>`) before it answers. It deletes only an organization it created itself in this same request (the answer to its own creation call showed it), and only while no workspace is bound to it. Any other organization is never deleted: one left by an earlier attempt, one created by a concurrent request, or one this request created without getting the answer. Unless a workspace is bound to it, the request names it in the warning `provisioning.workos_organization_left` instead (see below);
  - the provisioning commits first: the deletion that waited on the lock deactivates the new operator and records the tombstone. The workspace is kept. Later requests get 403 `account_deactivated`.

  A request can also stop after it created the WorkOS organization and before the locked write, for example when WorkOS does not create the owner membership. It then reads the user's standing under the user lock:
  - the user was deleted or deactivated meanwhile (a tombstone or a deactivated operator is stored): the request deletes the organization it created, under the same two limits as above, and answers 403 `account_deactivated`. A retry is refused before WorkOS is called;
  - no such row is stored, and the request stopped because WorkOS gave no owner membership (the creation or the role change failed or did not show an active owner, and the list of memberships shows none either or could not be read): the request reads the user from WorkOS once more. If WorkOS answers that it does not know the user (404), the API takes it that the user was deleted in WorkOS and that the `user.deleted` event has not arrived yet. The request deletes the organization it created, under the same two limits, and answers 401 `auth_invalid`. A caller whom WorkOS does not know at the first user lookup gets the same answer, so it is also what the next requests of this caller get until the event arrives; after the event they get 403 `account_deactivated`. The 401 says nothing new to the caller: it is about the user id in their own token. No tombstone is written from this answer; only the event writes one. Only the 404 counts. If the read fails in any other way, or WorkOS still knows the user, the organization is kept and the answer is 503 `service_unavailable`;
  - in every other case: the request answers 503 `service_unavailable` (or the refusal that stopped it) and the organization is kept on purpose. A later request of the same user that gets as far as this step finds the organization by its external id (`anseo-selfserve:<WorkOS user id>`) and goes on from there. A later request does not get that far when it is refused earlier, for example with 401 or 403 because the user was deleted in WorkOS meanwhile, or with 409 or 403 because of an invitation or a membership in another organization, or when it joins the user to an organization that invited them. Nothing in Anseo deletes the organization then.

  The deletion in WorkOS is best effort. If WorkOS refuses it or gives no answer, the request is still refused with the same answer (403 or 401), nothing is written, and the API logs the warning `provisioning.workos_organization_cleanup_failed` with the fields `workos_user_id` and `workos_org_id`. No workspace was bound to the organization just before the attempt. It may still be there, or be gone when only the answer was lost. Follow the steps "What to do with such a warning" below; do not delete it without them. Otherwise the API logs `provisioning.workos_organization_discarded`, with the same two fields. It does so after a success status and after a 404 ("already gone"), and does not read the organization back.

  **Organizations left in WorkOS: `provisioning.workos_organization_left`.** Every request that goes on to create the user's own workspace ends in one function, which decides what becomes of the WorkOS organization (`OwnWorkspace::settle` in `apps/api/src/routes/workspaces.rs`). It writes this warning, at most once per request, when the request leaves in WorkOS an organization, or possibly one, that no workspace is known to be bound to, and did not try to delete it. The one exception is a refused request that only found the organization (below the table). The fields are `workos_user_id`, `created_by_request`, `reason` and `workos_org_id`. With the reason `creation_unanswered` the organization id is not known, and the warning carries `external_id` instead. No token and no email address is in it. The reasons:

  | `reason` | `created_by_request` | Meaning |
  |---|---|---|
  | `request_failed` | `true` | This request created the organization and was refused (for example: WorkOS gave no owner membership, the locked write answered `provisioning.superseded`, or the database failed). Nothing says that the user is gone. |
  | `creation_unconfirmed` | `false` | WorkOS had no organization when the request looked, the creation call gave no usable answer, and the organization was there afterwards. Either this request created it and the answer was lost, or a concurrent request of the same user created it. The request was refused. |
  | `creation_unanswered` | `false` | WorkOS had no organization when the request looked, the creation call gave no usable answer, and the lookup after it failed or found nothing. An organization may exist in WorkOS. The request answered 503. The warning carries `external_id` (`anseo-selfserve:<WorkOS user id>`) and no `workos_org_id`. |
  | `workspace_elsewhere` | `true` or `false` | The request ended with 200 for another workspace. The usual cause: while it ran, another request of the same user joined them to an organization that had invited them. The user's own organization, which this request created or found, has no workspace, and no later request will bind one to it. |
  | `not_created_by_request` | `false` | The caller is deleted, deactivated or unknown to WorkOS, and the organization is not known to be created by this request, so it was not deleted. |
  | `binding_unknown` | `true` or `false` | The database could not say whether a workspace is bound to the organization, so it was kept, also when the request would otherwise have deleted it. It can follow a refusal, a 200 or a 201. After a 201 the workspace is bound. In the other cases it may or may not be bound. Step 3 below decides in every case. |

  This warning is not written when the database shows a workspace bound to the organization. A refused request that found the organization (WorkOS had it before the request looked) logs nothing as long as nothing says that the caller is gone, so that a retry that fails again does not repeat the warning.

  **What no warning covers.** When the API process stops during a request (a crash, a kill, a restart) after WorkOS created the organization, this warning is not written. The same holds when the request itself panics because of a bug in the API. A restart that waits for open connections can have this effect too: it does not wait for a request whose caller has closed the connection. Such an organization can only be found from the WorkOS side: its external id starts with `anseo-selfserve:` and no row of `organizations` has its id in `workos_org_id`. The same steps below apply to it; the WorkOS user id is the external id without `anseo-selfserve:`. A caller who closes the connection does not cut the request off: from the first look for the organization on, the request runs to its end in a task of its own. A request that joins a user to an inviting organization does not look at the user's own organization, so it does not log one that an earlier failed request left; the warning of that earlier request, if it wrote one, is the only record.

  **What to do with such a warning.** The steps are the same for `provisioning.workos_organization_left` with every reason and for `provisioning.workos_organization_cleanup_failed`. Keep their order: a user can try again between any two of them. Run the queries on the primary database, not on a replica: a replica can lack a workspace that was just committed.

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

  One case stays open. After WorkOS alone said "no such user" (no tombstone is stored yet), a concurrent request of the same user that already holds its owner membership can still commit its workspace, bound to the organization that was just deleted in WorkOS. The user is deleted in WorkOS in that case, so the `user.deleted` event deactivates the operator when it arrives. The workspace row stays, and its creator can no longer use it.

  **Memberships of a deleted user.** A deleted user is never given a role and never has one changed. Every removal still reaches them. The rule is in one place, `apply_role` in `crates/storage/src/repositories/workos_memberships.rs`, which the webhook receiver and the worker sweep both end in:
  - a membership event for a tombstoned user that has no operator can change the stored membership, and no role is written (webhook outcome `membership_recorded_unmapped`);
  - if an operator is mapped and the stored memberships name a role, that role is not written. When no removal is waiting, the role the operator already holds stays as it is, and the webhook outcome is `membership_not_applied_user_deleted`. When one is waiting, the next point applies. The worker sweep logs `email.membership_not_applied_user_deleted` in both cases;
  - a removal applies as for anyone. When no stored membership is active with a known role, a deleted or inactive membership removes the role (webhook outcome `membership_removed`). When one membership is deleted or inactive and has not been applied yet while another one is active, the role is removed too: the role the user holds is older than that removal, and the grant that would replace it is withheld. A deleted membership removes the user's brand grants in that organization, once per membership id, as for anyone;
  - an event whose role slug is not an Anseo role says nothing about the role, for a deleted user as for anyone: the warning `workos_webhook.unknown_role` is logged, and the event itself changes no role. For a user who has an operator the webhook outcome is `membership_role_unknown`.

  One case depends on the delivery order, and only for a deleted user: a suspension that WorkOS itself has already replaced by a later event of the same membership. It removes the role if it arrives before that later event, and is ignored if it arrives after it. In neither order is a role given.
- **Provisioning and membership events.** `POST /v1/workspaces` never writes a role itself. It hands each WorkOS membership that it uses (the owner membership of the new workspace, or the active memberships with a known role in organizations that have a workspace) to the same function the webhook receiver uses for an event (`receive_event` in `workos_memberships.rs`): the membership is stored in `workos_memberships`, and the role is then whatever the stored memberships of that user and organization say. This holds for the owner of a new workspace and for an invited user who joins an existing organization.
  - **The time of that state (T)** is the API clock before the API reads WorkOS, minus a safety margin of 30 seconds (`SEEN_AT_SAFETY_MARGIN_SECS` in `crates/storage/src/repositories/workspace_provisioning.rs`). It is not the time of the write. A membership event created before T is older than the state and loses against it. An event created after T is newer and wins, if it names a known role, a suspension or a deletion. A deletion wins whatever its time is. The current time is not used: it would make a real change that WorkOS made during the request look old, and that change would be lost.
  - **Two clocks.** T comes from the clock of the API host, and event times come from the clock of WorkOS. The API host must run a synchronized clock (for example NTP).
    - API clock ahead of WorkOS: a real change made in WorkOS shortly after the read (a suspension, a lower role) can look older than the state and be ignored. If WorkOS sends no later event for that membership, the user keeps the old role. The margin covers a difference of up to 30 seconds; a larger one is not covered. A deletion is not affected: it wins at any time.
    - API clock behind WorkOS: a stale event can win until the later event arrives, or requests answer 503 until the API clock is more than 30 seconds (the margin) past the time of the stored event. No change is lost.
  - **The margin is a chosen figure, not a measured one.** This repository does not know how far the two clocks differ in practice. A larger margin lets more stale events win for a while and makes the 503 below last longer; a smaller one loses a real change at a smaller clock difference. Because of the margin, an event that WorkOS created up to 30 seconds before the read counts as newer than the state and wins against it, also when it is stale.
  - **What the margin does to a user who joins.** A stale event inside the margin can give a joining user a HIGHER role than WorkOS shows at that moment. Example: at 11:59:50 someone makes a user `admin` of an organization in WorkOS, and at 12:00:00 lowers them to `viewer`. At 12:00:10 the user, who has no operator in Anseo yet, calls `POST /v1/workspaces` and is joined to the organization. WorkOS lists `viewer`. The `admin` event of 11:59:50 has already arrived and is stored, and the `viewer` event has not arrived. T is 11:59:40, the `admin` event is later than T, so it wins: the user gets `admin`. When the `viewer` event arrives, the role becomes `viewer`. If WorkOS never delivers that event, the user stays `admin` until the membership changes in WorkOS again. The same holds for a stale event created during the request. Without the margin (T is the time of the read) the listed `viewer` would win in this example, but a real change made just after the read would be lost whenever the API clock is ahead of the WorkOS clock. Which of the two is preferred is a product decision; the code implements the margin.
  - **The event for the new owner.** The code expects an `organization_membership.created` event for the membership that provisioning creates. This repository does not know which role slug that event carries or whether it arrives before or after the provisioning transaction commits, so the code handles every order. Before the workspace exists, the event is only stored (outcome `membership_recorded_unmapped`), and provisioning then meets it in the stored rows. After it, the event is handled as usual. If the event carries the slug `owner`, or a slug that is not an Anseo role, or is older than T, the result is the same in every order, also with the worker sweep at any point in between: one role, `owner`, and one stored membership. If it is later than T and carries another Anseo role, it counts as a later change (next point).
  - **A real later change.** An event created after T that names another known role, a suspension or a deletion counts as a change made in WorkOS, and it is applied: after provisioning, the owner gets that role or loses the role. If such an event is already stored when provisioning writes a new workspace, provisioning writes nothing at all (no workspace is committed without its creator as `owner`), logs `provisioning.superseded`, and answers 503 `service_unavailable`. A later request reads WorkOS again. What it answers depends on what WorkOS lists by then; the following is for a user with no invitation and no membership in an organization that has a workspace. If WorkOS lists the membership as active with the role `owner` (the stored event was stale, or the request set the role back, see below), the request succeeds when its own T is later than the stored event, that is when the API clock is more than 30 seconds past the time of that event, or as soon as an event that gives `owner` for that membership has arrived; until then it answers 503 again. This includes a stored suspension that is stale: 503 at first, and later 201. It does not include a stored deletion: that membership id never gives a role again, so the request keeps answering 503 as long as WorkOS lists that id as an active owner. If WorkOS lists the membership as inactive (the suspension is real), the request answers 403 `membership_removed`. If WorkOS lists it as active with another role, the request sets it back to `owner` first (next point). An event of exactly the time T counts as later when the tie rules of the membership module rank it higher: `admin` (or any other known role) wins over `owner`, and a suspension wins over both, so a suspension at exactly T removes the role after provisioning and gives 503 before it. For a user who joins an inviting organization, a stored event that is later than T and names another known role does not stop the request: the user gets the role of that event. The request answers 503 with `provisioning.superseded` only when the stored events leave the user without a role in every organization they would join.
  - **A retry can set the role back to `owner` in WorkOS.** When the user's membership in their own, not yet created workspace is active with another role (someone lowered it in WorkOS), the request sets it to `owner` in WorkOS (`PUT /user_management/organization_memberships/<id>`) before it writes. The answer to that call counts only when it shows an active membership of this user in this organization with the role `owner`; otherwise the API lists the user's memberships once, and if they show no active owner membership the request writes nothing and answers 503 `service_unavailable`, or 401 or 403 when the user is gone (see "Deleted users" above). The role is set in WorkOS also when the request then answers 503. This follows "the creator is the owner" and is a product decision, not a technical need. It applies only to the WorkOS organization with the user's own external id, and only while no workspace is bound to it.
  - **The answer to "create membership".** The API accepts it only when it shows an active membership of this user in this organization with the role `owner`. Otherwise it lists the user's memberships once. If they show no active owner membership either, the request writes nothing and answers 503 `service_unavailable`, or 401 or 403 when the user is gone. The next request that gets this far starts from the membership WorkOS lists: 409 `invitation_pending` for a pending one, 403 `membership_removed` for an inactive one, an active one with another role is set to `owner`, and with none it calls "create membership" again.
  - **Answers of WorkOS are checked.** The API uses an answer only for what the answer says itself. A user answer must carry the user id that was asked for, every listed membership that user id, every listed invitation the email address that was asked for (compared without regard to ASCII case), and an organization answer the external id that was asked for. For these, an answer about something else is logged as `provisioning.workos_failed` and counts as a failed call. What follows depends on the call:
    - the user lookup, both lists at the start of the request, and the lookup of the organization: 503 `service_unavailable`, and nothing is written;
    - the creation of the organization: the API looks the organization up by its external id. If it finds it, the request goes on and can end with 201, but the organization does not count as created by this request. Otherwise 503.

    The answers to "create membership" and to the role change are checked in another way (see the two points above): one that does not fit leads to one list call. It is logged only when it is an error or cannot be decoded, not when it shows another user, organization, status or role.
  - **What stays open.** A stale event that WorkOS created between T and the read (during the request, or in the 30 seconds before it) is applied until the later event arrives. A joining user can so get a higher role than WorkOS shows (see the example above). A stale suspension can take a role away, or stop the request with 503 while it is already stored. The code relies on WorkOS sending a later event for the change that made it stale; that event replaces it when it is delivered. If WorkOS never sends it, the stale state stays until the membership changes in WorkOS again.
  - **Before sign-ups open.** Do these five things before `ANSEO_SELF_SERVE_PROVISIONING` is switched on for real users:
    1. **Try the full flow against a real WorkOS environment**, with the API built with `--features workos` and the switch on. First do item 3 in that WorkOS environment, and point its webhook at this API with the events of section 1.2 of the runbook (`docs/runbooks/workos-legacy-auth-migration.md`). Without the role slugs step A fails, and without the webhook steps B, I, J and K cannot give the expected result. This has never been done from this repository. Go through the trial steps and the direct checks below and compare EVERY result with the expected one. Looking for 503 is not enough: a wrong assumption about WorkOS can also show as 401, as 403, as a 200 or 201 that is wrong, or not at all.
    2. **Access-token duration.** Confirm in the WorkOS dashboard that it is 10 minutes or less (see `session.revoked` below).
    3. **Role slugs.** Create `owner`, `admin`, `billing`, `operator` and `viewer` in WorkOS (`docs/runbooks/workos-legacy-auth-migration.md`, section 1.2).
    4. **Client address headers.** Set `ANSEO_CLIENT_IP_HEADER` and `ANSEO_TRUSTED_PROXIES` on the API and `ANSEO_WEB_CLIENT_IP_SOURCE_HEADER` on `apps/web`, as the runbook's section on self-serve workspace creation says. Without them no per-address limit applies. The source header must be one that the hosting platform sets itself, so that a client cannot send its own value.
    5. **Clock.** The API host runs a synchronized clock (see "Two clocks" above).

    **Trial steps: the expected results.** Every request needs its own Turnstile token. Each user has no other membership or invitation than the step says. For every step but A, no new organization appears in WorkOS when the request is sent. To see the events: `SELECT event_type, outcome, received_at FROM workos_webhook_events ORDER BY received_at DESC LIMIT 20`.

    | Step | What to do | Expected result |
    |---|---|---|
    | A | A new user without any invitation or membership creates a workspace | 201, `role` `owner`. One row in `organizations` has the `workos_organization_id` of the answer in `workos_org_id`. In WorkOS that organization has the name of the workspace and the external id `anseo-selfserve:<WorkOS user id>`, and the user is an active member with the role `owner` |
    | B | A few minutes later the same user sends the request again | 200 with the same `org_id`, and `role` still `owner`. `workos_webhook_events` has the `organization_membership.created` event of this user's membership |
    | C | In WorkOS, create an organization with the external id `anseo-selfserve:<id of another new user>`, as an earlier attempt would have left it, and add that user to it with the role `viewer`. Wait two minutes (an event younger than 30 seconds can give 503). Then that user creates a workspace | 201, `role` `owner`, and `workos_organization_id` is the organization you created. WorkOS now shows the role `owner` |
    | D | Invite a user who has no operator in Anseo to an organization that has a workspace. Before accepting, the user sends the request | 409 `invitation_pending` |
    | E | As D with another user, and write the address in the invitation with a capital letter that the user's own address does not have | 409 `invitation_pending` |
    | F | The user of D accepts the invitation, at least two minutes after it was sent, and sends the request again | 200 with the `org_id` of the inviting workspace and the invited role |
    | G | Another invited user accepts, and is removed from the organization in WorkOS before their first request | 403 `membership_removed` |
    | H | Add a user without an operator to an organization that has a workspace directly in WorkOS, **without an invitation**, and deactivate that membership before the user's first request | 403 `membership_removed` |
    | I | Change the role of the user of F in WorkOS to another Anseo role. When the event is recorded, the user sends the request | 200 with the new `role`. The `organization_membership.updated` event has the outcome `membership_synced` |
    | J | Remove the user of F from the organization in WorkOS and, when the event is recorded, send the request. Then add the user to the same organization again and, when that event is recorded, send the request once more | first 403 `membership_removed`, then 200 with the role given in WorkOS |
    | K | Delete the user of A in WorkOS. Send requests with an access token issued before the deletion that has not expired (an expired one gives 401) | 401 `auth_invalid` until the `user.deleted` event is recorded, which can be too short to see. Then 403 `account_deactivated`, and the event has the outcome `operator_deactivated` |

    During all steps the API log has no line with `provisioning.workos_failed`, `provisioning.workos_listing_too_long`, `provisioning.workos_organization_left` or `workspace_provisioning.unknown_role`. Look for them also when every answer was as expected.

    **Direct checks.** The steps do not show everything. Make these calls directly, with a test client, against the same WorkOS environment:

    | Check | What to do | Expected result |
    |---|---|---|
    | P1 | Read a WorkOS list that holds two entries, with `limit=1`. Read it again with `after` set to the value of `list_metadata.after` | the first answer has one entry and a value in `list_metadata.after`, the second has the other entry and no such value |
    | P2 | Create a test organization with an external id. Create a second one with the same external id. Delete the first. Read it by its external id | the second creation fails, the deletion gives a success status, and the read then gives 404 |
    | P3 | Read the invitations of the user of D before they accept and of the user of G, and the memberships of the user of D before they accept, as the API does (`email`, and `user_id` with the three `statuses[]` values) | the invitations carry `email`, `state` (`pending` for D, `accepted` for G), `organization_id` and `expires_at`, the accepted one also `accepted_user_id`. A membership that waits for the invitation, if there is one, has the status `pending` |
    | P4 | Read the user deleted in K by id. Create a membership for that user id in a test organization | 404, and the creation is refused |

    **What shows a wrong assumption.** The point is the number in the list "Not verified against the real WorkOS API" below. The letter is the trial step whose result then differs from the expected one. "Not shown" means that every step can give the expected result although the assumption is wrong; the direct check is named where there is one. Each row takes it that the other assumptions hold.

    | Point | Assumption that is wrong | What shows it |
    |---|---|---|
    | 1 | The path of `get_user`, answered with 404 | A: 401. Nothing is logged |
    | 1 | The path of `list_memberships`, `list_invitations`, `create_organization` or `create_membership` | A: 503 |
    | 1 | The path or the method of `update_membership` | C: 503 |
    | 1 | The path of `get_organization` | answered with 404: A as expected; C: 503, or 201 with another organization than the one you created. Answered with another error: A: 503 |
    | 1 | The path of `delete_organization` | not shown. P2 |
    | 1 | `user_id` or `email` as the filter of a list | refused by WorkOS: A: 503. Ignored: 503 as soon as the list holds an entry of somebody else, at the latest in D (`user_id`) and E (`email`) |
    | 1 | `statuses[]` as the filter of the membership list | refused: A: 503. Ignored, and only active memberships listed: H: **201 and a workspace of their own** instead of 403 |
    | 1 | `limit`, `after` or `list_metadata.after` | not shown. P1. If `list_metadata.after` has another name, **only the first page of a list is read, without an error** |
    | 1 | A required field is missing, null or of another type: `data` of a list; `id` or `email` of a user; `id` of an organization | A: 503. For the `id` of an organization: if only the answer to the creation lacks it, A as expected, with a `provisioning.workos_failed` line; if only the lookup lacks it, C: 503 |
    | 1 | The same for `email` or `state` of an invitation | D: 503 |
    | 1 | `email_verified` | missing: A: 403 `email_not_verified`. Null or another type: A: 503 |
    | 1 | `external_id` in an organization answer | missing in every answer: A: 503. Missing in the lookup only: C: 503. Missing in the answer to the creation only: A as expected, with a `provisioning.workos_failed` line |
    | 1 | `external_id` in the body of the creation | A: 503. If WorkOS ignores the field, the organization stays in WorkOS **without an external id**, and the operator steps above cannot find it |
    | 1 | `name` in the body of the creation | refused: A: 503. Ignored: A: the organization has another name in WorkOS |
    | 1 | `user_id` or `organization_id` in the body of "create membership" | A: 503 |
    | 1 | `role_slug` in a body | C: 503 (role change). A: 503 ("create membership"), unless WorkOS gives the role `owner` by itself |
    | 1 | The membership status `active` | C and F: 403 `membership_removed`. A: 503 when the answer to "create membership" has the other name too |
    | 1 | The membership status `pending` | not shown, because D and E answer 409 from the invitation. P3. It gives 403 instead of 409 to a user for whom WorkOS lists no open invitation |
    | 1 | The membership status `inactive` | no effect: every status but `active` and `pending` counts as removed |
    | 1 | The invitation state `pending` | D: **201 and a workspace of their own** instead of 409. If WorkOS also lists a pending membership, D as expected; then only P3 shows it |
    | 1 | The invitation state `accepted` | G: **201 and a workspace of their own** instead of 403. If WorkOS still lists the membership as not active, G as expected; then only P3 shows it |
    | 1 | `organization_id` of an invitation is missing | D and G, as for the two states |
    | 1 | `expires_at` or `accepted_user_id` of an invitation is missing | not shown. P3. An expired invitation that WorkOS still lists as `pending` can give 409, and one that another user accepted can give 403 |
    | 2 | An answer contains every earlier change | not shown. F, G and H can show that it is wrong, but not that it is right |
    | 3 | An event shows the state at its `created_at` | not shown. I can show that it is wrong, but not that it is right |
    | 4 | An event comes for every change | I and J, for the changes made there: without the event the result stays as before. Not shown for other changes |
    | 5 | `id`, `user_id`, `organization_id` or `status` of a membership is missing, null or of another type | missing in every answer: A: 503, with `provisioning.workos_failed` for `create_membership` and `list_memberships`. Missing in the list only: C: 503. When only the answer to "create membership" (A) or to the role change (C) lacks it, the result is as expected, with a `provisioning.workos_failed` line |
    | 5 | `role` of a membership | the whole `role` is missing or null in every answer: A: 503 without a `provisioning.workos_failed` line; the log has `provisioning.workos_organization_left` with the reason `request_failed`. Missing or null in the list only: F: 403 `unknown_role`. `role` is there without a text in `slug`: in every answer: A: 503 with `provisioning.workos_failed` for `create_membership` and `list_memberships`; in the list only: C and F: 503 with `provisioning.workos_failed` for `list_memberships`. When only the answer to "create membership" or to the role change is wrong, every step is as expected, because the API then reads the list |
    | 6 | A successful role change sets the role | C: 503 when the answer and the list show another role. 201 while WorkOS still shows `viewer`, when the answer shows `owner` wrongly |
    | 7 | A member who is added again gets a new membership id | J: the last answer is 403 `membership_removed` instead of 200 |
    | 8 | No membership for a deleted user | not shown. P4 |
    | 9 | 404 for a deleted user | K: another answer than 401, if the request comes before the event. Otherwise not shown. P4 |
    | 9 | Never 404 for a user who exists | not shown, except that A would answer 401 for that user. It cannot be checked before launch |
    | 10 | `user.deleted` is sent | K: the event is not recorded, and the answer never becomes 403 `account_deactivated`. Shown for this user only |
    | 11 | The external id is unique | not shown. P2 |
    | 11 | An organization can be read by its external id | as for the path of `get_organization` |
    | 12 | A deleted organization is gone | not shown. P2 |
    | 13 | The address of an invitation is returned as it was asked for | D or E: 503 with `provisioning.workos_failed` for `list_invitations` |
    | 13 | An invitation is found whatever the ASCII case of its address is | E: **201 and a workspace of their own** instead of 409. If WorkOS also lists a pending membership, E as expected; then read the invitations of that user directly |
    | 14 | The role of the `created` event | another Anseo role than `owner`, in an event that arrives after the workspace: B: that role instead of `owner`. In an event that arrives before it: A: 503 with `provisioning.superseded`. With another slug everything is as expected |

    Another name for `first_name` or `last_name` changes only the name of the workspace (when the request sent none) and the display name of the operator.

    **What cannot be proved before launch.** Points 2, 3 and 4 in general, point 10 for users other than the one in K, and the second half of point 9. If they are wrong:
    - points 2, 3 and 4: a user can get, or keep, a role or an access that WorkOS had before a change, until a later event arrives for that membership;
    - point 10: the operator of a deleted user is not deactivated, and their access tokens can still be used on other routes until they expire;
    - point 9: a user who exists gets 401. If it happens after their request created the WorkOS organization, the request can delete that organization, and a later request can create a new one.

    At the first `provisioning.workos_organization_discarded` after launch, look in WorkOS whether the organization is really gone.

    **Reading the log.**
    - `provisioning.workos_failed` has the fields `operation`, `status` and `error`, and no user id. `operation` is one of `get_user`, `list_memberships`, `list_invitations`, `get_organization`, `create_organization`, `delete_organization`, `create_membership` and `update_membership`. `status` is missing when WorkOS gave no answer and when the answer was about something else.
    - A 404 is logged there for `list_memberships`, `list_invitations`, `create_organization`, `create_membership` and `update_membership`. For `get_user`, `get_organization` and `delete_organization` a 404 is a normal answer and is not logged, so a wrong path of these three does not show there.
    - A single line can be harmless. For `create_membership` and `update_membership`: the user or the membership was deleted in WorkOS during the request. For `create_organization` and `create_membership`: two requests of the same user ran at the same time.
    - `provisioning.workos_listing_too_long` has the field `operation`. It means that a list did not end after 20 pages. The list then counts as failed.

  - **Not verified against the real WorkOS API.** The tests use a local fake. Nothing below was checked against WorkOS from this repository:
    1. the paths, query parameters, request bodies and field names of every call in `apps/api/src/provisioning/workos_api.rs`, including the paging of lists by `list_metadata.after`, the membership statuses `active`, `inactive` and `pending`, and the invitation states;
    2. that an answer of the WorkOS API includes every change made before the request;
    3. that a membership event shows the membership as it was at the event's `created_at`;
    4. that WorkOS sends a later event for every later change of a membership;
    5. that a membership, in a list and in the answers to "create membership" and to the role change, carries `id`, `user_id`, `organization_id`, `status` and `role.slug`. What a missing field does depends on the answer that lacks it; the table above has the cases;
    6. that a successful answer to the role change means the role is `owner`. The code does not rely on the status alone: it reads the answer, and lists the memberships when the answer does not show the role `owner`;
    7. that a membership that was deleted and added again gets a new id. A deleted membership id is final in the stored memberships;
    8. that WorkOS refuses to create a membership for a deleted user. If it did create one, a workspace could be committed for a user who is already deleted; the `user.deleted` event deactivates the operator when it arrives;
    9. that WorkOS answers 404 for a user it has deleted, and never for a user who still exists;
    10. that WorkOS sends `user.deleted` for every deleted user;
    11. that WorkOS keeps the external id of an organization unique, so that a second creation with the same external id fails, and that an organization can be read by its external id;
    12. that a success status for the deletion of an organization means it is gone;
    13. that WorkOS finds the invitations of an email address whatever the ASCII case of the address in the invitation is, and returns the address as it was asked for, apart from ASCII case;
    14. which role slug the `organization_membership.created` event for the new owner carries and when it arrives (see above; every order is handled).
- **Lock order.** Two advisory locks exist: the user lock above, and the membership lock (`hashtextextended('<WorkOS user id>:<WorkOS organization id>', 663)`) that serializes the changes to one member of one organization. A transaction takes the user lock first and only then membership locks of that same user. `user.deleted` takes the user lock alone. The webhook's membership handler and the worker sweep take the user lock and then one membership lock. Provisioning takes the user lock and then one membership lock for each organization whose membership it applies. Every holder of a membership lock therefore holds the user lock of the same user, so no two transactions can wait for each other. The order is described in `crates/storage/src/repositories/workos_sync.rs`. Product code takes the membership lock in one place only, behind `receive_event` and `apply_stored` in `workos_memberships.rs`, and that place takes the user lock first.
- **Unknown WorkOS role.** Only the known role names (`owner`, `admin`, `billing`, `operator`, `viewer`) are mapped. The access-token check, provisioning, the webhook receiver and the worker sweep read one list (`KNOWN_ROLES` in `crates/storage/src/repositories/workos_memberships.rs`), and a test fails if it differs from the `org_role` database type. An active membership with an unknown or missing role is skipped with a warning and never removes or changes a role the member already has. The warning is `workspace_provisioning.unknown_role` in provisioning, `workos_webhook.unknown_role` in the webhook receiver and `email.membership_unknown_role` in the worker sweep. In provisioning, if the user has active memberships in organizations that have a workspace and every one of them has an unknown or missing role, the request is refused with 403 `unknown_role` and nothing is written.
- **`session.revoked`.** Access tokens are verified statelessly, so the access token of a revoked session stays valid until it expires (see "Clock skew" below). This is accepted on one condition: the WorkOS access-token duration is at most 10 minutes.
  - **Figure.** The WorkOS default is 5 minutes. This repository does not set or override it, and the API does not check how long a token was issued for. It checks when the token expires.
  - **Where it is configured.** WorkOS dashboard, Applications > Sessions, "Access token duration".
  - **Sources.** <https://workos.com/docs/authkit/sessions> (the dashboard setting) and <https://workos.com/blog/session-management-for-frontend-apps-with-authkit> (the 5-minute default).
  - **Clock skew.** The API accepts a token for up to 60 seconds after its `exp` (`CLOCK_SKEW_SECS` in `crates/authn/src/workos.rs`). The worst case after a revocation is therefore the configured duration plus 60 seconds: 6 minutes at the default, 11 minutes at the 10-minute limit.
  - **Before launch.** The operator must open the WorkOS dashboard and confirm that "Access token duration" for the production application is 10 minutes or less. The value there has not been checked from this repository.
