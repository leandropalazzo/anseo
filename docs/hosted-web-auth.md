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
  `/no-workspace`. Nothing is provisioned by the dashboard.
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
Providers and Brand, and onboarding skips the deployment step.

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

## Workspace provisioning: deleted users and unknown roles (Story 66.6)

- **Deleted users (`user.deleted`).** The WorkOS webhook receiver (Story 66.3) calls `WorkspaceProvisioningRepo::record_deleted_user` for every `user.deleted` event, whether or not an operator is mapped to the WorkOS user id. In one transaction the recorder:
  1. takes the per-user advisory lock, `pg_advisory_xact_lock(hashtextextended(<WorkOS user id>, 66006))`, the same lock every provisioning write takes;
  2. writes a tombstone to `workos_deleted_users`: the WorkOS user id and the time of the first recording. A redelivery keeps the first row;
  3. sets `deactivated_at` on an operator already mapped to that WorkOS user id, if it is still active. The operator row, its memberships and its roles are kept, and an earlier deactivation time is not changed.

  It returns whether the tombstone was newly recorded or already present, and the id of the operator it deactivated, if any. It needs `SELECT` and `UPDATE` on `operators` and `SELECT` and `INSERT` on `workos_deleted_users`; the tombstone migration grants the latter to an existing runtime role that can update `operators`.

  When a tombstone exists and no operator is mapped, `POST /v1/workspaces` answers 403 `account_deactivated` before it calls WorkOS: no operator is created, no stored membership is applied and no WorkOS organization is created. A deactivated operator gets the same 403. The write paths check the tombstone again under the lock, so a deletion and a provisioning for the same user cannot interleave:
  - the deletion commits first: the provisioning that waited on the lock finds the tombstone and writes nothing (403 `account_deactivated`). A request that was already past the first check may have created its WorkOS organization by then; that organization has no Anseo workspace and no Anseo operator;
  - the provisioning commits first: the recorder that waited on the lock deactivates the new operator and records the tombstone. Later requests get 403 `account_deactivated`.
- **Unknown WorkOS role.** Only the known role names (`owner`, `admin`, `billing`, `operator`, `viewer`) are mapped. An active membership with an unknown or missing role is skipped with a warning (`workspace_provisioning.unknown_role`) and never removes a role the member already has. If every active membership has an unknown role, the request is refused with 403 `unknown_role` and nothing is written.
- **`session.revoked`.** Access tokens are verified statelessly, so the access token of a revoked session stays valid until it expires. This is accepted on one condition: the WorkOS access-token duration is at most 10 minutes.
  - **Figure.** The WorkOS default is 5 minutes. This repository does not set or override it: the API only checks the `exp` claim of each token.
  - **Where it is configured.** WorkOS dashboard, Applications > Sessions, "Access token duration".
  - **Sources.** <https://workos.com/docs/authkit/sessions> (the dashboard setting) and <https://workos.com/blog/session-management-for-frontend-apps-with-authkit> (the 5-minute default).
  - **Clock skew.** The API accepts a token for up to 60 seconds after its `exp` (`CLOCK_SKEW_SECS` in `crates/authn/src/workos.rs`). The worst case after a revocation is therefore the configured duration plus 60 seconds: 6 minutes at the default, 11 minutes at the 10-minute limit.
  - **Before launch.** The operator must open the WorkOS dashboard and confirm that "Access token duration" for the production application is 10 minutes or less. The value there has not been checked from this repository.
