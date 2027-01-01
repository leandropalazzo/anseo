# Deploy manual

## Getting started

Install the `anseo` CLI (macOS / Linux, no Rust or Docker required):

```sh
curl -fsSL https://anseo.ai/install | sh
```

Then scaffold a project and follow the interactive tier prompt:

```sh
anseo init
```

The sections below describe each tier in detail. `anseo init` detects and
recommends the right one for your machine.

---

One multi-project core, **three deployment tiers**. They share the same engine, config (`anseo.yaml`), and data model — you pick a tier by how much you want running, and you can move up a tier later without changing your project.

| Tier | What runs | Reach for it when… |
|---|---|---|
| **0 — solo CLI** | just `anseo`, on demand | ad-hoc analysis, CI gates, scripting |
| **1 — single binary** | `anseo serve` (API + worker, one process) | an always-on single node, no Docker |
| **2 — Docker Compose** | API + worker + web + Postgres, as containers | the full stack incl. the dashboard |

Migrations apply automatically on first connect in every tier, so there is no separate "migrate" step.

---

## Tier 0 — solo CLI

No long-running services. You point `anseo` at a Postgres and invoke it when you need it. (`ogeo` remains a deprecated alias for the `anseo` CLI.)

```bash
export DATABASE_URL=postgres://anseo:anseo@localhost:5432/anseo
anseo init                                  # type 0 at the tier question; then: brand name, first question, provider key, benchmark
anseo prompt run                            # run prompts × the providers listed in anseo.yaml, extract + persist
anseo report generate --format markdown
anseo check visibility --expect-rank-lte 3  # exit-code gate for CI
```

Everything is one-shot. Nothing listens on a port; nothing runs between invocations. This is also the tier CI uses.

On a terminal, `anseo init` recommends Tier 1 or Tier 2 (Tier 2 when Docker Compose is available), never Tier 0: type `0` at the tier question to get this tier. With `--yes`, or without a terminal, a new project is always Tier 0.

On Tier 0, `anseo init` ends with a first benchmark and prints a verdict (brand, visibility, win or loss, blind spot, top rival, and how many cells ran and failed). On a terminal it first asks for your brand name while `anseo.yaml` still holds the scaffold's placeholder, for a first question while every prompt still holds the scaffold's example text (that text is an instruction to you, not a question a customer would ask), and for a provider and its API key if no key is configured. It writes the brand, the question, and the provider whose key you typed, to `anseo.yaml`. The benchmark runs every prompt of your own on every provider declared in `anseo.yaml`; if the file declares none, on every provider that has a key.

Without a terminal, or with `--yes`, nothing is asked and `anseo.yaml` is not edited. The scaffold's placeholder text is never sent to a provider, so the benchmark needs an `anseo.yaml` with your own brand and at least one prompt of your own, and a configured key:

```bash
anseo init --yes --skip-benchmark            # scaffold only: no key needed, no provider call
# edit anseo.yaml: brand.name, your prompts, your providers
OPENAI_API_KEY=sk-... anseo init --yes --json   # benchmark of that file, result as one JSON object
```

For scripts and CI: the last command in an empty directory, or on an untouched scaffold, exits 64 even though the key is there. It writes the scaffold if there is none, calls no provider, does not open the database, and its message says what to change. Commit the edited `anseo.yaml` and run the command in that directory (it resumes from the existing file), or pass `--skip-benchmark` if you only want the scaffold. With a real brand and prompt but no key, the command exits 66 and names the variable to set. A prompt that still holds the example text is left out when the file has others of your own. If the file declares no provider, the benchmark uses the providers that have a key, but `anseo prompt run` has nothing to run until you add the `providers:` block that init prints.

A stored key belongs to the brand named in `anseo.yaml`. Set `brand.name` before you run `anseo login <provider>`. If you change `brand.name` later, run `anseo login <provider>` again, or keep the key in its environment variable. Without `DATABASE_URL` the benchmark still runs but nothing is stored. Flags, the JSON shape, the verdict rules and exit codes: [CLI manual, `anseo init`](cli.md#anseo-init).

---

## Tier 1 — single binary (`anseo serve`)

One process runs the REST `/v1` API **and** the background worker (schedules, anomaly detection, alert/webhook delivery) in-process — no Compose, no separate worker.

```bash
anseo serve                                 # API + worker on 127.0.0.1:8080
anseo serve --port 9000                     # change the port
anseo serve --projects-dir /srv/anseo              # project dir holding anseo.yaml (default: cwd)
anseo serve --bind 0.0.0.0:8080             # non-loopback bind — read the warning below
```

**Postgres — two modes, chosen automatically:**

- **No `DATABASE_URL`** → `anseo serve` provisions and supervises a **managed child Postgres** for the lifetime of the process (and stops it cleanly on shutdown). Nothing else to install — this is the zero-dependency path.
- **`DATABASE_URL` set** → it uses your external Postgres unchanged.

```bash
DATABASE_URL=postgres://anseo:anseo@db.internal:5432/anseo anseo serve
```

**Binding & safety.** The default bind is `127.0.0.1:8080` (localhost-only). A **non-loopback bind with no API keys configured is refused** — so you can't accidentally expose an unauthenticated instance. Before binding to a public interface: create API keys (`anseo api key create`) and put the process behind your own TLS / auth / network controls.

> **Standalone exposure baseline (Tier 2).** Before you set `ANSEO_BIND_HOST=0.0.0.0`:
> 1. **Rotate the bootstrap key — in the database, not just `.env`.** The shipped `ANSEO_BOOTSTRAP_API_KEY` is a well-known dev credential, seeded into Postgres on first boot (only when zero keys exist) under the name `bootstrap`. If you already booted the trial with the default, changing the env var does **not** revoke the persisted key. Mint a fresh named key, point `.env` at it, then revoke `bootstrap`:
>    The `anseo` CLI is **not** bundled in the runtime images, so run it from a
>    host install (cargo-installed or a release binary) against the stack's
>    published Postgres (`127.0.0.1:5432`) and the same project config. Match the
>    credentials to your `.env`:
>    ```bash
>    export DATABASE_URL="postgres://anseo:anseo@127.0.0.1:5432/anseo"   # match .env
>    # a) Mint a new key — the plaintext is printed ONCE; copy it.
>    anseo api key create --name prod --config ./anseo.example.yaml
>    # b) Set ANSEO_BOOTSTRAP_API_KEY to that plaintext (web/SSR + healthchecks
>    #    authenticate with it), then recreate the api/web containers.
>    $EDITOR .env && docker compose up -d
>    # c) Revoke the well-known dev key (by name; idempotent).
>    anseo api key revoke --name bootstrap --config ./anseo.example.yaml
>    ```
>    Setting a strong `ANSEO_BOOTSTRAP_API_KEY` *before the first `up`* seeds that value instead and avoids the rotation entirely.
> 2. **Rotate `POSTGRES_PASSWORD` and `ANSEO_KEYRING_PASSPHRASE`.** Keep the password URL-safe, or set a percent-encoded `DATABASE_URL` directly (see `.env.example`).
> 3. **Datastores stay localhost.** Postgres/Redis publish on `127.0.0.1` regardless of `ANSEO_BIND_HOST`; `0.0.0.0` only opens the api/web ports. Keep it that way — Redis has no auth.
>
> This is **enforced**, not just advised: a `preflight` guard runs before api/worker/web and **refuses to start the stack** if `ANSEO_BIND_HOST` is non-loopback while `ANSEO_BOOTSTRAP_API_KEY`, `ANSEO_KEYRING_PASSPHRASE`, or `POSTGRES_PASSWORD` is still the shipped dev default or unset. A localhost trial is unaffected. (Rotating the env still requires step 1's in-DB revoke if you already booted with the default key.)

---

## Tier 2 — Docker Compose

The full containerized stack — API, worker, web dashboard, and Postgres — from `infra/docker`.

```bash
cp infra/docker/.env.example infra/docker/.env   # defaults are fine for a local run
docker compose -f infra/docker/compose.yml up -d
docker compose -f infra/docker/compose.yml ps    # wait until services are healthy
docker compose -f infra/docker/compose.yml down  # tear down
```

**Localhost-only by default.** Every published port binds to `127.0.0.1`. Override the interface with the `ANSEO_BIND_HOST` env var **only** once the instance is behind your own network controls. Other knobs (`POSTGRES_PORT`, credentials, …) live in `.env` with sensible defaults baked into `compose.yml`.

> Working from a source checkout? `scripts/local-deploy.sh` wraps build → up → health-wait and rebuilds only stale app images.

### Tier 2, standalone — production, no source checkout

For a production / self-host deploy you don't need to clone the repo at all. A single standalone `compose.yml` pulls the **published, version-pinned** GHCR images and wires the same stack (Postgres + Redis + api + worker + web):

```bash
curl -fsSL https://anseo.ai/compose.yml        -o compose.yml
curl -fsSL https://anseo.ai/.env.example       -o .env
curl -fsSL https://anseo.ai/anseo.example.yaml -o anseo.example.yaml   # required: bind-mounted into api + worker

# Set ANSEO_VERSION, rotate every "CHANGE THIS" secret, and edit
# anseo.example.yaml (brand, prompts, providers) before exposing.
$EDITOR .env anseo.example.yaml

docker compose up -d
docker compose ps        # wait until every service is (healthy)
```

Versioned snapshots are served too (e.g. `https://anseo.ai/compose/0.5.0.yml`) so a deploy can pin an exact bundle. Same localhost-only default (`ANSEO_BIND_HOST`); the artifact source lives at [`infra/standalone/`](../../infra/standalone/README.md). Before exposing to the internet, follow the exposure baseline below.

---

## After it's up (any tier)

- **Analytics (ClickHouse).** Optional and connected **separately** — use the dashboard's guided setup (Tier 2) or `anseo analytics migrate-to-clickhouse`. The core loop works on Postgres alone.
- **Scheduling & alerts.** Declared in `anseo.yaml` and executed by the worker — in-process on Tier 1, the worker container on Tier 2. See the [CLI manual](./cli.md) (`anseo schedule`, `anseo webhook`).
- **Health.** Tier 1: the API answers on its bind address. Tier 2: `docker compose ps` reports every service healthy.
- **Moving up a tier.** Point a higher tier at the same `DATABASE_URL` and it picks up your existing projects and history — the config and data model don't change between tiers.

### Activation state

`GET /v1/setup/status` returns `activation_state`, derived on every request (first match wins):

| State | Meaning |
|---|---|
| `needs_setup` | No instance sentinel row yet, or the database could not be queried. |
| `needs_onboarding` | No provider API key is configured. |
| `onboarding_complete` | A key is configured, but no live prompt run that counts has succeeded. |
| `activated` | At least one prompt run from a real provider call has succeeded, and it was not a run of placeholder text. |

Each prompt run records its provenance in `prompt_runs.source`: `live` for a real provider call, `mock` for a synthetic one (`anseo prompt run --use-mock-provider`, `POST /v1/prompt-runs` with `"provider": "mock"`, test seeding). **Mock runs never activate an instance**, however many succeed.

**Runs of placeholder text never activate an instance either.** `anseo init` scaffolds a placeholder brand (`Your Brand`) and an example prompt whose text is an instruction to you. `anseo prompt run`, `POST /v1/prompt-runs` and schedules send them like any other text, so such a run is real provider traffic, but it says nothing about your brand. It is stored and shown like every run; only `activation_state` and the funnel figures below leave it out. A run is left out when:

- its prompt text had the same words as the example prompt when the run was made (spacing and line breaks do not matter), whatever the brand. The prompt's name does not matter. The answer is recorded with the run in `prompt_runs.example_prompt`, so replacing the text later does not change it. For a run pushed through `POST /v1/ingest/run`, the text declared for that prompt at that moment is what counts;
- or its project's brand is `Your Brand` (case and surrounding spaces do not matter), whatever the prompt. Runs already stored under that project stay left out.

**Moving from the placeholder brand to your own.** A run counts only if its project has your own brand, and a stored run stays in its project.

For `anseo prompt run` with `DATABASE_URL` set, it is enough to edit `anseo.yaml`: set `brand.name` and replace the example prompt. The next run is stored under the new brand's project, which is created if it does not exist. A provider key that was stored for the old brand has to be stored again ([CLI manual](cli.md#anseo-init), "Stored keys and the brand name").

For the API server and schedules, editing the file is not enough. If the database has exactly one active project when the API server starts, the server uses that project's stored brand instead of the one in `anseo.yaml`. `POST /v1/prompt-runs` stores a run under the project of the API key, and a schedule runs for the project it was created in. Once the `Your Brand` project has runs, move to a new project:

1. Edit the `anseo.yaml` that the server reads, as above.
2. With `DATABASE_URL` set to the server's database, run `anseo prompt run --config <that file>`. It calls your providers, then stores the new project, the prompts of the file and the runs.
3. Create an API key for the new project: `anseo api key create --name <name> --config <that file>`. Do this before the restart: if the new project has no active key and `ANSEO_BOOTSTRAP_API_KEY` still holds the old project's key, the API server does not start (`duplicate key value`).
4. Restart the API server and the worker. With two active projects, the API server takes the brand from the file.
5. Send `POST /v1/prompt-runs` with the new key and with `X-Anseo-Project: <your brand>`. The header is needed while more than one project is active, but it does not choose the project of the run: a request with an old key still stores the run under the old project. Create your schedules again with `POST /v1/schedules`, the new key and the same header. The old project's schedules keep running until you pause or delete them.

While the `Your Brand` project has no runs at all, `PUT /v1/setup/brand` can rename it instead; restart the API server afterwards. Once it has runs, a new name is refused with 409.

**Upgrading an instance that already has runs of the example prompt.** Migration `20261230180000_prompt_runs_example_prompt` marks an older run when its prompt still has the example text at the time of the migration. If you had already replaced the text, the older run cannot be recognised and counts as real. To correct one, set `example_prompt = TRUE` on it by id. An instance whose only live runs used placeholder text goes from `activated` back to `onboarding_complete`.

**Upgrading an instance that already has mock runs.** The `source` column was added by migration `20261230120000_prompt_runs_source`. Earlier versions did not record provenance, so every run stored before that migration is marked `live`, including any mock runs. An instance that only ever ran mock prompts before upgrading can therefore still report `activated`. To correct it, reclassify the old rows once after migrating:

```sql
-- Runs created through the API's mock provider are identifiable by name.
UPDATE prompt_runs SET source = 'mock' WHERE provider = 'mock';
```

Runs from `--use-mock-provider` and test seeding were stored under a real provider name (`openai`, `anthropic`, …) and cannot be identified by a column. If they matter, reclassify them by id or by the time window in which they were created (`WHERE started_at < '…'`), or delete them. Runs created after the migration need no action.

### Time to first run

`GET /v1/setup/funnel-stats` says how long the instance took from `anseo init` to its first real run. It covers the whole instance, not one project, but the request passes the same two checks as `/v1/setup/status`:

| Header | Value |
|---|---|
| `X-Anseo-API-Key` | an active API key of any project on the instance |
| `X-Anseo-Project` | the project/brand name. You can leave it out while the instance has exactly one active project. With more than one, for example when runs are stored under an old and a new `brand.name`, a request without it is answered 404. Send the name of any of them: the figures are the same whichever you name. |

```json
{
  "init_at": "2026-06-01T10:00:00Z",
  "first_live_run_at": "2026-06-01T10:05:00Z",
  "seconds_to_first_run": 300,
  "activation_state": "activated",
  "telemetry_mode": "local"
}
```

| Field | Meaning | `null` when |
|---|---|---|
| `init_at` | When the instance sentinel row was created: normally the first `anseo init` that was given this database. `anseo init --reinit` replaces the row, so the time is then that of the re-init. | The sentinel row or its table does not exist. |
| `first_live_run_at` | Start of the earliest run that succeeded, came from a real provider call and was not a run of placeholder text (the rule above). | There is no such run. |
| `seconds_to_first_run` | Whole seconds between the two. `0` when the run is older than `init_at`, for example after `--reinit`. | Either of the two is `null`. |
| `activation_state` | The same value as in `/v1/setup/status`. | Never. |
| `telemetry_mode` | Always `local`. | Never. |

Once the request has passed both checks, the answer is HTTP 200, also when the figures could not be read from the database. In that case the object also has an `error` string, the three figures are `null` and `activation_state` is `needs_setup`; `null` then means "unknown", not "not yet". The `error` string is a fixed text (`activation probe failed`, or `activation probe timed out after 1000ms`); the database error detail is written to the API log only.

A request that does not pass the checks gets no figures:

| Status | Cause |
|---|---|
| 401 | The API key is missing, malformed, unknown or revoked, or it could not be looked up. If the database is down, the key check is what fails: you get 401 even with a valid key, not 200 with `error`, and the API log has `auth.lookup_failed`. |
| 404 `project_not_found` | `X-Anseo-Project` names no project on this instance; or it is missing (or `default`) and the instance does not have exactly one active project; or the project could not be looked up in the database, and the API log has `api.project_resolve.storage_error`. |

**These figures stay on your instance.** They are computed from your own database when you ask for them and returned to you. Anseo does not collect them: nothing stores them or sends them anywhere.
