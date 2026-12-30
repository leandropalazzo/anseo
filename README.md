# Anseo

**Can AI agents and AI search read, understand and cite your site?** The audit answers in one command, with no signup, API keys or database.

```bash
npx anseo audit https://example.com
```

> **Not published yet.** The `anseo` npm package and the v0.6.0 release it downloads are not available, so the `npx` commands below do not work yet. Until then, [build from source](#build-the-audit-from-source).

## Quickstart

```bash
# Score a site for AI citation-readiness (0–100) and list what to fix
npx anseo audit https://example.com

# Machine-readable output for coding agents and CI
npx anseo audit https://example.com --format json

# Fail CI when a high-severity readiness rule is violated
npx anseo audit https://example.com --fail-on high
```

Illustrative report (invented values for a made-up page, showing the layout only):

```text
Anseo audit report
Target: https://example.com
Overall score: 80/100
Pages crawled: 1

https://example.com/ — 80/100
  title: Example Domain
  [identity/medium] identity.canonical_url — Declare a canonical URL so engines can resolve duplicate page variants.
  [extractability/medium] extractability.question_headings — Use question-form H1/H2/H3 headings for answerable sections.
```

The launcher downloads the binary for macOS or Linux (arm64 or x64), verifies its SHA-256 and caches it. Later runs reuse the cached binary, and re-check it against the release `SHA256SUMS`, so they need network access. See [`npm/README.md`](npm/README.md).

### Build the audit from source

```bash
git clone https://github.com/leandropalazzo/anseo.git
cd anseo
cargo run --release -p anseo-cli --bin anseo -- audit https://example.com
```

`anseo audit` checks 10 open rules in three groups:

- **Identity**: `identity.schema_org_json_ld`, `identity.canonical_url`, `identity.site_name`, `identity.llms_txt`
- **Extractability**: `extractability.answer_blocks`, `extractability.question_headings`, `extractability.semantic_sections`
- **Corroboration**: `corroboration.outbound_links`, `corroboration.named_sources`, `corroboration.source_context`

### Use the audit from your coding agent (MCP)

Once published, an MCP client can start the server through the same package:

```json
{
  "mcpServers": {
    "anseo": {
      "command": "npx",
      "args": ["-y", "anseo", "mcp", "serve"]
    }
  }
}
```

The `audit` tool needs no API, database or key unless `persist` is true. See the [npm package's MCP notes](npm/README.md#mcp-server) for the other tools.

See also the [AI-Readiness Benchmark](https://anseo.ai/benchmark).

## What Anseo is

Anseo is the self-hostable observability stack for AI search visibility — track how your brand ranks in LLM responses, against your competitors, over time. Fully open source (MIT); runs entirely in your own deployment.

```bash
anseo init                                  # scaffold anseo.yaml
anseo login openai                          # store a provider key (OS keychain / age file / env)
anseo login anthropic
anseo prompt run                            # run declared prompts × providers, extract + persist
anseo report generate --format markdown     # summarize a recent window
anseo check visibility --expect-rank-lte 3  # CI gate on ranking (FR-15)
anseo dashboard open                        # open the local dashboard
```

The closed local loop:

```text
YAML config -> CLI prompt runs -> provider calls -> mention/citation extraction -> PostgreSQL persistence -> dashboard -> anseo serve (or Docker Compose)
```

**v0.5.0** wrapped that loop in a full operability surface (the OSS GA): a programmable REST `/v1` API with auto-generated TypeScript + Python SDKs, scheduled runs with anomaly alerts and webhook/Slack/SMTP delivery, ClickHouse-backed analytics, seven provider adapters, a GitHub Action, and a redesigned dashboard.

**v0.6.0** closes Phase 3: an MCP server, a GEO recommendation engine, guided setup/deployment flows, plus a plugin SDK and a browser extension (both shipping as preview/substrate — see the caveats below). See [`CHANGELOG.md`](CHANGELOG.md).

## Deploying each tier

One multi-project core, three ways to run it — pick by how much you want running.

**Tier 0 — solo CLI.** Just `anseo` against a Postgres you point it at; no long-running services. (`ogeo` remains a deprecated alias for the `anseo` CLI.)

```bash
export DATABASE_URL=postgres://anseo:anseo@localhost:5432/anseo
anseo init && anseo login openai
anseo prompt run
```

**Tier 1 — single binary (`anseo serve`).** One process runs the REST API + the worker in-process. With no `DATABASE_URL` it provisions and supervises a **managed child Postgres** (nothing else to install); set `DATABASE_URL` to use your own. Binds `127.0.0.1:8080` by default.

```bash
anseo serve                                         # managed child Postgres; API+worker on :8080
DATABASE_URL=postgres://… anseo serve --port 8080   # …or bring your own Postgres
```

Bind to a non-loopback address (`--bind host:port`) only behind your own auth/network controls — a public bind prints a startup warning because the web and MCP surfaces are not key-gated. See [Production deployment](docs/production-deployment.md) for reverse-proxy/TLS guidance.

**Tier 2 — Docker Compose.** The full stack (API + worker + web + Postgres) from `infra/docker`.

```bash
cp infra/docker/.env.example infra/docker/.env     # defaults are fine for a local run
docker compose -f infra/docker/compose.yml up -d
docker compose -f infra/docker/compose.yml ps      # wait for healthy
```

Every published port binds to `127.0.0.1` by default; override with `ANSEO_BIND_HOST` only behind your own network controls. ClickHouse analytics is connected separately via the dashboard's guided setup. See [Production deployment](docs/production-deployment.md) for Caddy/nginx reverse-proxy configs and the pre-launch checklist.

A single operator runs **multiple projects** (brands) per deployment; the CLI, web dashboard, and MCP server all thread the selected project through every call.

## Exposing Anseo safely (security baseline)

**Do not expose Anseo to a public network without a reverse proxy, TLS, and auth in front of it.** The OSS stack has no built-in authentication for the web dashboard or MCP surfaces; only the `/v1` REST API enforces per-project API keys. `anseo serve` binds `127.0.0.1` by default; if you override that to a public interface it prints a non-blocking warning reminding you to put a proxy in front.

See **[docs/production-deployment.md](docs/production-deployment.md)** for:
- Copy-paste Caddy (automatic TLS) and nginx reverse-proxy configs with auth
- Docker Compose `ANSEO_BIND_HOST` guidance
- The five-item pre-launch production checklist

## Repo model (inverted open-core, ADR-007)

This public `anseo` repo is the **canonical OSS source of truth** — make OSS changes here. A private `anseo-internal` repo overlays it via git submodule and adds commercial/Pro capabilities (premium hallucination/brand-accuracy verdicts, hosted-cloud infra) — **none of which appears in this repo**. See [`docs/open-core-boundary.md`](docs/open-core-boundary.md) for the full MIT-OSS vs private split.

## Layout

```text
apps/
  api/      Axum REST `/v1` API binary
  worker/   background worker (scheduled runs, alert/webhook delivery)
  cli/      `anseo` CLI binary (ships `ogeo` as a deprecated alias)
  mcp/      MCP server binary
  web/      Next.js dashboard (the canonical Anseo dashboard)
crates/
  core/             shared core contracts (Secret, error/exit-code taxonomy, secret store)
  providers/        provider adapters (OpenAI, Anthropic, Gemini, Perplexity, Grok, Mistral, OpenRouter)
  extractors/       mention and citation extraction
  storage/          PostgreSQL persistence + migrations
  analytics/        analytics query layer (Postgres + ClickHouse)
  scheduler/        schedule evaluation
  benchmark/        public-benchmark consent + payload (client)
  recommendations/  GEO recommendation engine
  plugin-host/      plugin host + sandbox (ed25519 TOFU signing, capability catalog)
  plugin-manifest/  plugin manifest tooling
  wire-schema/      shared API/schema DTOs + OpenAPI generation
extension/          MV3 browser extension (preview)
packages/           generated TypeScript / Python / Go SDKs
infra/
  docker/           Docker Compose stack
  github-action/    `anseo check` GitHub Action (bats + smoke tests)
```

## Toolchain

- Rust: `1.95.0`, edition 2021, pinned in `rust-toolchain.toml`
- Node: LTS; package manager `pnpm` (for `apps/web`)

## Verification

```bash
cargo build
cargo test
./scripts/check-production-deployment-docs.sh
./scripts/check-release-images-workflow.sh

cd apps/web && pnpm install && pnpm build && pnpm lint
```

## Programmable surface (REST `/v1` + SDKs)

`apps/api` exposes a read + write REST API under `/v1`, authenticated with per-project API keys. OpenAPI is generated from `crates/wire-schema`, and the TypeScript + Python + Go SDKs in `packages/` are generated from that spec (a CI drift gate keeps them in sync).

```bash
anseo api key create --name ci       # plaintext shown once
cargo run -p anseo-api               # serve on :8080
```

## Scheduling, alerts & webhooks

YAML `v0.2` schedule definitions drive the background worker (at-most-once delivery), which surfaces visibility + citation anomalies and fans notifications out to webhooks (HMAC-signed, retry ladder, auto-disable), Slack, and SMTP.

## Analytics (ClickHouse)

A ClickHouse analytics backend with a Postgres↔ClickHouse parity test and live routes (`/v1/analytics/{citation-graph,heatmap,volatility}`). Migrate idempotently with `anseo analytics migrate-to-clickhouse`.

## MCP server

`apps/mcp` is a Model Context Protocol server (stdio + HTTP/SSE) that lets an LLM client (Claude Desktop, Cursor, Zed) query and drive a project. It exposes a closed set of 16 tools: read/analyze (`run_prompt`, `get_visibility`, `compare_brands`, `get_citations`, `list_trends`, `search_benchmarks`, `list_suite_prompts`), act (`audit`, `ingest_run`), the recommendation lifecycle (`recommend.list`, `recommend.show`, `recommend.ack`, `recommend.dismiss`, `recommend.mark_acted`), and plugins (`list_plugins`, `install_plugin`). `audit` runs inside the MCP server, so it works with no API, database, or key. `search_benchmarks` calls the public benchmark service. The other tools proxy over loopback to the `/v1` API (start it with `anseo serve`).

```bash
anseo mcp serve
anseo mcp install-config              # write a Claude Desktop / Cursor / Zed snippet
```

## GEO recommendations

The `recommendations` crate emits prioritized, reproducible recommendations (deterministic kinds plus LLM-assisted kinds behind a determinism allow-list + cost cap), each with a lifecycle (surfaced → acknowledged → acted/dismissed) and webhook events. Available via `anseo recommend`, REST `/v1/recommendations`, and the MCP `recommend` tool.

## Preview surfaces

Two surfaces are in the tree but ship as **preview** — substrate and contracts are landed, but several behaviors are still mock-backed. Treat them as not-yet-production:

- **Plugin SDK** (`crates/plugin-host`, `crates/plugin-manifest`, `anseo plugin`) — manifest validation, ed25519 TOFU signing + revocation, namespace claims, and the capability catalog are real; sandbox execution, the registry, and marketplace surfaces are mock-backed.
- **Browser extension** (`extension/`) — the MV3 manifest, service worker, paste-token bind, and the five-layer privacy invariant are real; per-site adapters, Shadow-DOM overlays, citation chips, popup, and the prompt-analysis classifier are mock-backed.

## CLI error mapping

CLI commands return structured exit codes (stable within a major version): `0` success · `1` visibility check failed · `2` provider error · `64` config error · `65` data error · `66` auth/permission · `70` internal. On `2`, the `error_kind` field carries `provider_unauthorized` / `provider_rate_limited` / `provider_timeout` / `provider_5xx` / `provider_invalid_response` / `network_error`. Defined in `crates/core/src/error.rs`.

## Privacy posture

Localhost-first. Provider keys stay local, raw responses stay in your deployment, and Anseo sends no telemetry to Anseo-controlled services except via explicit opt-in (e.g. the public benchmark).

## License

MIT — see [LICENSE](./LICENSE).
