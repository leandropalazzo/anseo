# Anseo CLI Manual (`anseo`)

The `anseo` binary is the primary control plane: bootstrap a project, run prompts, schedule monitoring, gate CI, manage API/webhooks/plugins, and run audits. Source: `apps/cli/src` (clap-derived; `--help`/`--version` on every command).

> **Upgrade note.** The temporary alias under the previous CLI name is removed: scripts, cron jobs and CI steps must call `anseo`. Nothing is deleted on your machine; a symlink left by an earlier install still points at `anseo`, and you can remove it yourself.
>
> The well-known dev bootstrap key also changed. An existing Compose dev stack keeps the key already seeded in its database, and the previous well-known dev default and the new one are not interchangeable. Either keep your own key in `.env` (`ANSEO_BOOTSTRAP_API_KEY`, which Compose also passes to the web container as `ANSEO_API_KEY`), or reset the dev database volume (this deletes its data) so the new default is seeded.

**Conventions**
- Most commands resolve config from `--config <PATH>` (default `./anseo.yaml`).
- Exit code `0` on success; on error the underlying `AnseoError.exit_code()` is used. CI-gating commands return non-zero deliberately (see each).
- Output formats are per-command: `table`/`json`, `human`/`json`/`markdown`, or `report`/`json`.

---

## 1. Project setup

### `anseo init`
Scaffold a new project — writes `anseo.yaml`, `.gitignore`, `README.md`.
- `--dir <DIR>` target (default cwd) · `--force` overwrite without prompting · `--no-overwrite` refuse overwrite & exit non-zero if any file exists (CI-safe).
- **Use case:** start a project; `--no-overwrite` for non-interactive provisioning.

### `anseo login <provider>`
Capture & persist a provider API key into the secret store.
- `provider` ∈ `openai | anthropic | gemini | perplexity | grok | mistral | openrouter` (or a plugin provider). Key read interactively.
- Each maps to an env var fallback (`OPENAI_API_KEY`, …); missing-key errors name the var or this command.
- **Use case:** authenticate a provider before running prompts.

---

## 2. Prompts — `anseo prompt`

| Command | Purpose | Key flags |
|---|---|---|
| `anseo prompt add` | Add a tracked Prompt to YAML | `--name` (slug) `--text` `--description` `--config` (interactive if omitted) |
| `anseo prompt list` | List declared prompts | `--format table\|json` |
| `anseo prompt run` | Execute Prompts × Providers, persist runs | `--prompt <NAME>` (repeat) `--provider <NAME>` (repeat) `--use-mock-provider` (deterministic) |

- **Use cases:** declare what to track; `prompt run` is the core data-collection command. `--use-mock-provider` gives deterministic canned responses for smoke tests / screenshots.

---

## 3. Reporting & CI checks

### `anseo report generate`
Summary report over a recent window.
- `--format human|json|markdown` (default human) · `--window 24h|7d|30d` (default 7d; accepts s/m/h/d).
- **Use case:** periodic visibility summary — markdown for PRs/docs, json for tooling.

### `anseo check visibility`  *(CI gate)*
Assert a brand's ranking stays at/below a threshold.
- `--prompt <SLUG>` `--brand <NAME>` (must match `brand.name`) `--expect-rank-lte <N>` `--no-run` (check persisted data only).
- **Exit:** designed to exit **2** when all providers errored / nothing evaluable (hard CI failure).
- **Use case:** **visibility-as-code** — fail CI when brand ranking regresses (pairs with the `leandropalazzo/anseo/infra/github-action@v1` GitHub Action).

---

## 4. Dashboard

### `anseo dashboard open`
Open or print the local dashboard URL.
- `--url <URL>` (default `ANSEO_DASHBOARD_URL` or `http://127.0.0.1:5173`) · `--print` (headless/CI — print instead of launch).

---

## 5. Database — `anseo db`

| Command | Purpose | Flags |
|---|---|---|
| `anseo db backup` | Portable `pg_dump` archive | `--output <PATH>` (default `anseo-backup-<date>.sql.gz`) `--database-url` |
| `anseo db restore` | Restore a backup | backup file arg · `--database-url` |

- **Use case:** local backup/restore / migrate between machines.

---

## 6. Scheduling — `anseo schedule`

| Command | Purpose | Key flags |
|---|---|---|
| `anseo schedule add` | Declare a recurring run | `--name` `--cron` (cron or `hourly\|daily\|weekly\|every N minutes\|every N hours`) `--prompt` (repeat) `--provider` (repeat) `--debounce-minutes <N>` `--allow-expensive` (exceed monthly cost cap) |
| `anseo schedule list` | List schedules | `--format table\|json` |
| `anseo schedule remove` | Remove a schedule | `--name` |

- **Use case:** automate recurring monitoring with **cost guardrails** (projected monthly cost is capped unless `--allow-expensive`).

### `anseo worker status`
Print background worker status (the process that executes scheduled runs).

---

## 7. REST API keys — `anseo api key`  *(Phase 2)*

| Command | Purpose | Flags |
|---|---|---|
| `anseo api key create` | Generate a key (**plaintext shown once**) | `--name` |
| `anseo api key list` | List keys | `--active-only` (hide revoked) |
| `anseo api key revoke` | Revoke by name | `--name` `--reason` |

- **Use case:** manage programmatic access to the `/v1` REST API (the same API the web app and MCP server use). Pipe run-level data into BI/warehouse via the REST surface using these keys.

---

## 8. Webhooks — `anseo webhook`  *(Phase 2)*

| Command | Purpose | Key flags |
|---|---|---|
| `anseo webhook add` | Declare a target (prints a fresh secret) | `--name` `--target-url` (HTTPS) `--event-kinds` (csv) |
| `anseo webhook list` | List webhooks | `--active-only` |
| `anseo webhook rotate-secret` | New secret (old stops working) | `--name` |
| `anseo webhook reenable` | Re-enable after auto-disable | `--name` |

- **Event kinds:** `prompt_run.completed`, `visibility.regression`, `schedule.missed`, `visibility.anomaly`, `citation.anomaly`.
- Delivery: HMAC-SHA256 signed, ≤30s p95, retried (1s/30s/5m/1h/6h), auto-disabled after 5 permanent failures.
- **Use case:** push events into Slack/PagerDuty/your own handler — alerting like Alertmanager.

---

## 9. Public benchmark — `anseo benchmark`  *(Phase 2)*

| Command | Purpose | Flags |
|---|---|---|
| `anseo benchmark optin` | Opt project into the public dataset | `--yes` (skip terms prompt) `--actor` `--note` |
| `anseo benchmark optout` | Stop future contributions | `--actor` `--note` |
| `anseo benchmark status` | Show consent state | — |

- **Use case:** contribute to / withdraw from the anonymized public benchmark dataset (data-sharing is opt-in and audited).

---

## 9b. Canonical suite — `anseo suite`  *(Story 40.5)*

| Command | Purpose |
|---|---|
| `anseo suite list` | Print the canonical GEO benchmark slugs, one per line |
| `anseo suite check <slug>` | Exit `0` when `<slug>` is canonical, `1` when it is not |

- **Use case:** validate the `prompt_slug` values your external instrumentation emits before shipping runs through `/v1/ingest/run`.

---

## 10. Analytics backend — `anseo analytics`  *(Phase 2)*

### `anseo analytics migrate-to-clickhouse`
Migrate Postgres analytics into ClickHouse pre-aggregated tables (idempotent).
- `--days <N>` (1–365) rolling window per prompt · `--citation-limit <N>` (1–500) top-N domains.
- **Use case:** move analytics to ClickHouse for high-volume scale.

---

## 11. Plugins — `anseo plugin`  *(Phase 3)*

| Command | Purpose | Key flags |
|---|---|---|
| `anseo plugin validate <path>` | Validate a manifest YAML (no load/verify) | — |
| `anseo plugin search <query>` | Search the registry index | `--registry <DIR>` `--refresh` |
| `anseo plugin install <ns/name[@ver]>` | Download, verify signature, install | `--registry` `--allow-unsigned` |
| `anseo plugin list` | List installed plugins | `--allow-unsigned` |
| `anseo plugin remove <id>` | Remove a plugin | — |
| `anseo plugin upgrade <ns/name[@ver]>` | Upgrade | `--registry` `--allow-unsigned` `--accept-new-capabilities` |
| `anseo plugin keygen` | Generate an Ed25519 signing keypair | `--out <PATH>` (write secret seed to file; prints public key to stdout) |
| `anseo plugin sign <VERSION_DIR>` | Sign a plugin bundle and emit its namespace claim | `--namespace <NS>` (required) `--keyid <ID>` (default `root`) `--author-key-file <PATH>` `--key-file <PATH>` |

- **Use case:** extend the platform (providers, trend kinds) via the plugin SDK / registry. By default, search reads the live GitHub registry at `leandropalazzo/plugin-registry` and caches `index.toml` for up to one hour; `--refresh` forces a re-check. Capability widening on upgrade requires explicit `--accept-new-capabilities`.
- **Surface boundary:** plugins reach users through *existing* surfaces only (the `plugin:<id>:<kind>` namespace) — they cannot mint new MCP tools, Web routes, or CLI verbs. See the [Plugin Surface Boundary](../plugin-surface-boundary.md) for the load-path gates, signing requirements, and the one accepted parity exception.

---

## 12. MCP server — `anseo mcp`  *(Phase 3)*

| Command | Purpose | Key flags |
|---|---|---|
| `anseo mcp serve` | Start the MCP server | `--transport stdio\|http+sse` `--bind <addr>` (default `127.0.0.1:7071`) `--allow-public` |
| `anseo mcp status` | Probe a running server | `--base-url <URL>` (default `http://127.0.0.1:7071`; an `http` or `https` address, anything else is an error) |
| `anseo mcp tools` | List the registered MCP tools from the local `/v1/mcp/tools` catalog | `--api-url <URL>` (default `http://127.0.0.1:8080`) `--json` |
| `anseo mcp install-config [client]` | Write an MCP config snippet | `client` = `claude-desktop`(default)\|`cursor`\|`zed` · `--config-path` · `--api-key` (or `ANSEO_API_KEY`) |

- **Use case:** expose Anseo to AI assistants. `install-config` writes the editor/desktop snippet for you. See the [MCP manual](./mcp.md).

---

## 13. AI-crawler observability & audit

### `anseo crawlers`
Verified AI-bot frequency, pages crawled, trends.
- `--days <N>` (default 30) · `--include-unverified` · `--format table|json` · `--ratio` (show crawl-to-refer ratio instead).
- **Use case:** see which AI crawlers (GPTBot, ClaudeBot, …) hit your site; `--ratio` shows whether crawls convert to referrals (degrades to `crawls_only` until referral attribution exists).

### `anseo audit <target>`  *(Epic 32 — CI gate)*
Crawl owned pages and score citation-readiness (Identity / Extractability / Corroboration heuristics — open, in-tree).
- `target` = URL, sitemap URL, `file://`, or local HTML fixture.
- `--format report|json` · `--max-pages <N>` (default 25) · `--timeout-ms <N>` (default 10000) · `--fail-on <id|low|medium|high>` (repeatable/csv).
- **Use case:** **audit-as-code** — score your pages for LLM citation-readiness; gate CI on rule id or severity via `--fail-on`.

---

## 14. Single-binary server — `anseo serve`  *(Story 37.1)*

Runs the HTTP API and the background worker in one process. With no `DATABASE_URL` set it provisions and supervises a managed child Postgres; set `DATABASE_URL` to use external Postgres. Binds `127.0.0.1` by default.

| Flag | Default | Purpose |
|---|---|---|
| `--projects-dir <DIR>` | cwd | Directory containing `anseo.yaml` |
| `--bind <ADDR>` | `127.0.0.1:<port>` | Full bind address (`host:port`) — overrides `--port` |
| `--port <PORT>` | `8080` | Port to bind on `127.0.0.1` when `--bind` is not given |

Binding to a non-loopback address prints a startup warning because the web and MCP surfaces are not key-gated; put a reverse proxy + TLS + auth in front. See [Production deployment](../production-deployment.md).

```bash
anseo serve                                        # managed child Postgres; API+worker on :8080
DATABASE_URL=postgres://… anseo serve --port 8080  # bring your own Postgres
```

---

## 15. Project management — `anseo project`  *(Story 36.6)*

Multi-project management. All verbs require `DATABASE_URL`. See ADR-004 for the project-selection precedence (`--project` > `anseo project use` marker > `anseo.yaml` brand > sole active project).

| Command | Purpose | Key flags |
|---|---|---|
| `anseo project list` | List active (non-archived) projects | `--json` (machine-readable) |
| `anseo project create <brand>` | Create a project from a brand name | `--variant <NAME>` (repeatable) `--site-url <URL>` |
| `anseo project use <project>` | Select a project as the working-dir default (writes `.anseo/selected-project`) | — |
| `anseo project shred` | **IRREVERSIBLE** crypto-shred this project's benchmark key (GDPR Art. 17 right to erasure). Destroys the per-project KEK so every sealed benchmark contribution — native and ingested — becomes permanently undecryptable. | `--project <ID\|NAME>` `--yes` (skip confirmation prompt) `--actor <ID>` `--note <TEXT>` |

- **Use case:** provision and switch between multiple brand/project contexts in one Anseo deployment. Use `shred` for right-to-erasure compliance (irreversible — confirmation required unless `--yes`).

---

## 16. Recommendations — `anseo recommend`  *(Phase 3 Story 19.7)*

GEO recommendation lifecycle. All verbs require `DATABASE_URL`. Use `--project` (global flag) to select the project.

| Command | Purpose | Key flags |
|---|---|---|
| `anseo recommend generate` | Assemble live project facts, run the engine, and persist results (dedup-aware) | `--config <PATH>` (default `anseo.yaml`) |
| `anseo recommend list` | List active recommendations for the current project, newest first | `--config <PATH>` (default `anseo.yaml`) |
| `anseo recommend show` | Show one recommendation by id (full JSON) | `--id <ID>` (required) `--config <PATH>` |
| `anseo recommend ack` | Surfaced → Acknowledged | `--id <ID>` (required) `--config <PATH>` |
| `anseo recommend dismiss` | Dismiss a recommendation (from Surfaced or Acknowledged) | `--id <ID>` (required) `--config <PATH>` |
| `anseo recommend mark-acted` | Acknowledged → Acted; missing evidence emits a `lifecycle.evidence_missing` warning | `--id <ID>` (required) `--evidence-url <URL>` `--note <TEXT>` `--config <PATH>` |

- **Use case:** triage and close GEO recommendations from the CLI. Pairs with `GET /v1/recommendations` and the MCP `recommend.*` tools.

---

## 17. Export archive — `anseo export`  *(Story 27.7)*

### `anseo export bundle`
Export all brands, prompts, and run history to a portable checksummed gzip archive for self-host migration. **Provider keys are never included.**

| Flag | Default | Purpose |
|---|---|---|
| `--output <PATH>` | `anseo-bundle-<ISO-date>.json.gz` in cwd | Archive output path |
| `--database-url <URL>` | `DATABASE_URL` env | Postgres connection string |

Prints the archive path and an uncompressed SHA-256 checksum on success.

---

## CI recipes

**Fail a build if brand ranking regresses:**
```yaml
- uses: leandropalazzo/anseo/infra/github-action@v1
  with: { prompt: best-running-shoes, brand: Acme, expect-rank-lte: 3 }
# or raw:  anseo check visibility --prompt best-running-shoes --brand Acme --expect-rank-lte 3
```

**Fail a build if a page isn't citation-ready:**
```bash
anseo audit https://example.com --fail-on high --max-pages 50
```

**Export run data for BI (json → your pipeline):**
```bash
anseo report generate --format json --window 30d | your-loader
```

---

## Instrumentation SDKs

To feed **externally-executed** LLM runs into Anseo from your own application
(the OpenTelemetry pattern), use the thin instrumentation SDKs in
[`packages/`](../../packages/) — Python (`sdk-python`, `anseo_observe`),
TypeScript (`sdk-typescript`, `@anseo/observe`), and Go (`sdk-go`). They wrap a
call and POST the run to `/v1/ingest/run`, best-effort. Full usage: see the
[Instrumentation SDK manual](./instrumentation.md).
