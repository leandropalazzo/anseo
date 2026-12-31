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

`ANSEO_API_KEY` is never read in hosted mode, and no request carries it. Do not
set it on a hosted deployment.

In the WorkOS dashboard register the redirect URI, set the sign-out redirect to
the application origin, and point invitation links at `https://<host>/invite`.

The API needs `WORKOS_CLIENT_ID`, `WORKOS_JWKS_URL` and `WORKOS_ISSUER`, and a
mapped user, organization and role for each person who should see data.

## Deployment requirements

- **One web instance, or sticky sessions.** Run a single `apps/web` process, or
  have the load balancer send every request from one browser to the same
  instance (affinity on the session cookie or the client). The session itself
  lives in the sealed cookie, so any instance can read it. Refreshing it is the
  part that is not shared: a WorkOS refresh token can be used once, and the one
  result is kept only in the memory of the process that spent it
  (`lib/auth/refresh-coalescer.ts`: per process, 30 seconds, at most 500
  entries). When a session expires a page usually sends several requests at
  once. On one instance they all get that one result. Spread over several
  instances, each spends the same token, WorkOS accepts the first and refuses
  the rest, and a refused instance clears the session cookie: the user is
  signed out in the middle of their work.
- **Access logs must drop the query string on `/callback` and `/invite`.** The
  reverse proxy or platform access log in front of the dashboard must record
  these two paths without their query string: it holds the WorkOS `code` and
  `state` and the invitation token. The dashboard itself logs the path only,
  answers both with `Referrer-Policy: no-referrer`, and leaves them out of the
  `next dev` request log.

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
- **Cookies.** The session and `anseo_project` cookies are `Secure` whenever
  the registered redirect URI is https, and each is expired with the attributes
  it was set with, `Secure` included. The only exception is a redirect URI on a
  local `http` loopback origin, where neither setting nor expiring uses
  `Secure`, because a browser would not store the cookie otherwise.
- **API calls.** Server renders and route handlers send the user's own access
  token. If the API answers `401 auth_invalid`, the session is refreshed once and
  the call retried once; if the refresh fails the session is cleared. No other
  response is retried. When a freshly refreshed token is still refused, the
  session is cleared and the user lands on `/sign-in-again`, which has a Sign in
  button and does not redirect by itself.
- **Concurrent refresh.** Refresh tokens are single use, so each server process
  gives every request holding the same one a single result, kept in memory for 30
  seconds (at most 500). **Separate instances do not share it:** see Deployment
  requirements above.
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
  the invitation. The token goes to AuthKit and is never logged.
- **Cross-origin requests.** Every mutating route requires proof of same origin
  (`Origin` or `Sec-Fetch-Site`).

## Not available when hosted

Site analytics, setup (including provider API keys and ClickHouse), the plugin
marketplace and installer, hallucination review, the developer overview,
per-tool MCP call logs, crawler ingest, and the source-connection panel on
Crawlers. The navigation does not offer them. Settings leaves out the
self-host sections (privacy, deployment, extractors, team and the self-host
billing note), and onboarding skips the deployment step. The setup screen's
deployment-wide provider keys stay self-host only. The `anseo` CLI drives a
self-host install, so the Overview page (including its CLI card), the
onboarding steps and the command palette show no CLI command when hosted.

## Hosted settings: billing and keys

Settings adds three hosted screens (Story 66.7). Self-host never shows them and
has none of their routes.

| Screen | Offered to | What it does |
|---|---|---|
| Billing | Owner, Admin, Billing | Plan and Run Credit balance. Owner and Billing can start a plan or credit-pack checkout and open the billing portal. Admin is read-only. |
| Project provider keys | Owner, Admin, Operator, Viewer | Per project: stored keys by provider and last characters. Owner, Admin and Operator can set, rotate and remove. Viewer is read-only. |
| Analytics model keys | Owner, Admin, Operator, Viewer | The organization's own model endpoint for analytics questions, or the managed default. |

- **Role.** The screens take the role from the session's access token to decide
  which controls to show (`GET /api/settings/access`). The API decides every
  request from the membership it stores, and a refusal is shown as such.
- **Plan.** Your own provider keys and analytics endpoint need the Agency or
  Enterprise plan. On Free, Starter and Pro the API refuses even the read with
  `byok_requires_agency_or_enterprise`; the screens then explain managed credits
  and show no key form.
- **Analytics model keys today.** The API requires `org.update` on every
  analytics key route, so Operators and Viewers are refused the read as well and
  see a notice instead of metadata.
- **Secrets are write-only.** A key is sent once and only `key_hint` (its last
  four characters) comes back. Nothing is kept in browser storage.
- **Routes.** `/api/billing/{credits,checkout,credit-packs/checkout,portal}`,
  `/api/projects/:id/providers/byo-key` and
  `/api/analytics/byok[/use-managed-default]` forward the signed-in user's access
  token. A request that presents an API key or an `Authorization` header is
  refused with 403 `api_key_not_accepted`. Writes need proof of same origin.
- **Project ids.** The API lists a project id as a ULID and reads the
  provider-key path only as a UUID. They are the same 16 bytes.
  `/api/projects/:id/providers/byo-key` takes either form, converts a ULID
  (`lib/settings/project-id.ts`) and puts only the UUID in the API path. Anything
  else is answered 404 without a call to the API.
- **A stopped redirect.** After a checkout or portal redirect starts, the
  billing buttons stay off so that nothing is started twice. A browser reports
  nothing when the user stops that page load, so if the page is still shown 20
  seconds later the buttons work again.
- **Stripe.** The browser is sent only to the checkout or portal address the API
  returns. The checkout return addresses are set by the server from the public
  origin, which must be listed in the API's `BILLING_REDIRECT_ALLOWED_ORIGINS`.
  No price is shown in the dashboard: the API returns none.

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
HOSTED_SETTINGS_CAPTURE=1 pnpm test:e2e:hosted hosted-settings-visual
                        # settings screenshots: each role and plan, desktop and 390px, dark and light
pnpm test:e2e:real-api  # against a real API built with --features workos
```

The hosted browser stack listens on 3100 to 3103. To run it beside another
checkout, set `HOSTED_APP_PORT` (dashboard), `HOSTED_WORKOS_PORT` (mock WorkOS),
`HOSTED_API_PORT` (fake API) and `HOSTED_DATA_PORT` (data mock); unset, the last
three follow the dashboard's port.

`test:e2e:real-api` needs `DATABASE_URL` (a migrated, disposable database),
`psql`, and `ANSEO_API_BIN` pointing at an `anseo-api` built with
`--features workos`. It listens on 3200 to 3202; set `REAL_APP_PORT`
(dashboard), `REAL_WORKOS_PORT` (mock WorkOS) and `REAL_API_PORT` (API) to move
it. The seed is not repeatable: use a fresh database for each run.
