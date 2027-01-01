# Anseo CLI Manual (`anseo`)

The `anseo` binary is the primary control plane: bootstrap a project, run prompts, schedule monitoring, gate CI, manage API/webhooks/plugins, and run audits. Source: `apps/cli/src` (clap-derived; `--help`/`--version` on every command). (`ogeo` remains a deprecated alias for the `anseo` CLI.)

**Conventions**
- Most commands resolve config from `--config <PATH>` (default `./anseo.yaml`).
- Exit code `0` on success; on error the underlying `OpenGeoError.exit_code()` is used. CI-gating commands return non-zero deliberately (see each).
- Output formats are per-command: `table`/`json`, `human`/`json`/`markdown`, or `report`/`json`.

---

## 1. Project setup

### `anseo init`
Scaffold a new project — writes `anseo.yaml`, `.gitignore`, `README.md` — then bring the chosen tier up. On an interactive terminal it recommends a tier and asks; with `--yes` or without a terminal it uses Tier 0. The recommendation is Tier 2 when Docker Compose is available and Tier 1 otherwise, never Tier 0: to get Tier 0 on a terminal, type `0` at that question. If `anseo.yaml` already exists (and `--force` is not given) it keeps the files and resumes from the tier in that file.

| Flag | Effect |
|---|---|
| `--dir <DIR>` | Target directory (default cwd). |
| `--force` | Overwrite existing files without prompting. |
| `--no-overwrite` | Matters only while `anseo.yaml` does not exist: if `.gitignore` or `README.md` exists, exit 64 and write nothing. If `anseo.yaml` exists, init resumes from it with or without this flag: it does not fail, writes no scaffold file, and on Tier 0 goes on to the benchmark. |
| `--yes` | Non-interactive: nothing is asked. No tier prompt (a new project gets Tier 0); on Tier 0 no brand, prompt, key or provider question, and `anseo.yaml` is not edited. On Tier 0 a new project therefore exits 64 after the scaffold, unless `--skip-benchmark` is given (see "Placeholder text" below). Existing `.gitignore` / `README.md` are overwritten unless `--no-overwrite` is given. |
| `--adopt-instance` / `--reinit` | Resolve a sentinel mismatch with the database (adopt the database's identity / start a fresh one). |
| `--no-open`, `--timeout-secs <N>` | Tier 1 and 2: do not open the browser / how long to wait for the backend (default 30). |
| `--skip-benchmark` | Tier 0: stop after the scaffold. Nothing is asked, no provider is called. |
| `--json` | Print exactly one JSON object on stdout and no human text (see below). |

**Tier 1 and 2** start the backend, wait for it and print the setup URL and first-run code on stderr; the first result is produced in the web onboarding. `--skip-benchmark` has no effect there. With `--json` they print a `skipped` object.

**Tier 0 — first benchmark.** Tier 0 has no web onboarding, so `anseo init` itself runs the first benchmark and prints a verdict. Questions are asked only when a person is at the terminal and `--yes` is not given, and never on stdout: they go to stderr, the hidden key prompt to the terminal itself.

1. **Brand.** The scaffold's `anseo.yaml` holds a placeholder brand, "Your Brand" (recognised whatever its case). While it does:
   - on an interactive terminal, init asks for the brand name first and writes it to `brand.name` in `anseo.yaml`. An empty entry or the placeholder itself is refused (three attempts, then exit 64: the file is unchanged and no key is asked for). A key that was stored for the placeholder project earlier (by `anseo login` on the untouched scaffold) is moved to the new brand's project.
   - with `--yes` or without a terminal, nothing is asked, the file is not changed and the benchmark is refused with exit 64 (see "Placeholder text" below).
2. **First question.** The scaffold's only prompt, `example-prompt`, holds an example text ("Replace this with a real prompt your customers would ask an AI assistant …"). That text is an instruction to you, not a question a customer would ask, so an answer to it says nothing about your brand. A prompt counts as the example while its text has the same words as the scaffold's; line breaks and spacing do not matter. While every prompt does:
   - on an interactive terminal, init asks for a first question and writes it as the `text` of the first such prompt, in place of the example text. The prompt keeps its name; its "Example placeholder" description is removed. An empty entry or the example text itself is refused (three attempts, then exit 64: the prompts are unchanged, no key is asked for and no provider is called; a brand name typed just before stays written). If more than one prompt holds the example text, only the first is replaced and the others are left out of the run.
   - with `--yes` or without a terminal, nothing is asked, the file is not changed and the benchmark is refused with exit 64 (see "Placeholder text" below).

   If at least one prompt is your own, no question is asked, on a terminal or not: your prompts run and the ones that hold the example text are left out.
3. **Key.** If no provider key is configured:
   - on an interactive terminal, it asks which provider to use and then for the API key (hidden input), and stores the key in the same secret store as `anseo login`, for this project. An empty key is refused (three attempts). The key must reach a durable backend (OS keychain or the encrypted file); if none is available init stops and names the environment variable to use instead. The key is never printed or logged.
   - with `--yes` or without a terminal, it exits with code 66 and a message on stderr naming the environment variable(s) to set (`OPENAI_API_KEY`, `ANTHROPIC_API_KEY`, `GEMINI_API_KEY`, `PERPLEXITY_API_KEY`, `GROK_API_KEY`, `MISTRAL_API_KEY`, `OPENROUTER_API_KEY` — only those of the providers declared in `anseo.yaml`, when it declares any) and `anseo login <provider>`. When a key is still stored for the placeholder brand, the message says so and says to store it again. The scaffolded files are kept, so running `anseo init` again after setting the key resumes.
4. **Providers.** Every prompt of your own in `anseo.yaml` is sent to every provider declared under `providers:`, through the same run path as `anseo prompt run`. If `anseo.yaml` declares no provider (the scaffold does not), every provider that has a key of its own is used, with its default model. `anseo prompt run` reads only `providers:` and would then have nothing to run, so init brings the file in line:
   - the key was typed in this run: its provider is added to `providers:` without a further question;
   - keys were already configured and a person is at the terminal: init asks before adding the provider(s); on "no" it prints the block to add;
   - with `--yes` or without a terminal: the file is left alone and the block to add is printed on stderr (`providers_to_add` in the JSON object).

   A file that declares at least one provider is never changed. A project without prompts, or with only plugin providers, is refused with code 64.
5. **Store.** With `DATABASE_URL` set, the runs are stored in `prompt_runs` exactly as `anseo prompt run` stores them (`source = 'live'` for real providers). Without it the benchmark still runs and the verdict says the result was not saved.
6. **Verdict** on stdout; progress, warnings and next steps on stderr.

**Placeholder text.** `anseo init` never sends the scaffold's own text to a provider, so the benchmark needs your brand and at least one prompt of your own:

| `brand.name` | `prompts:` | What init does |
|---|---|---|
| the placeholder | any | No benchmark: exit 64. On a terminal init asks for the brand first, so this happens only with `--yes` or without a terminal. |
| your brand | only the example text | No benchmark: exit 64. On a terminal init asks for a first question first, so this too happens only with `--yes` or without a terminal. |
| your brand | some your own, some the example text | Runs your own prompts. The others are left out: they are not sent, not stored and in no figure. |
| your brand | all your own | Runs them all. |

With `--yes` or without a terminal, the refusal comes right after the scaffold: no key is read, no provider is called, and the database is not opened, even when `DATABASE_URL` is set. The scaffolded files are kept. The message gives the steps in the order that works: edit `anseo.yaml`, then give a provider key if none is configured, then run `anseo init` again (it resumes from the file); or pass `--skip-benchmark`. The brand comes before the key because a stored key belongs to the brand name (see "Stored keys and the brand name"). The refusal is the same whether a key is configured or not. **Scripts and CI jobs** that run `anseo init --yes` in an empty directory get this exit 64, with or without a key: commit an `anseo.yaml` with your brand and prompts first, or add `--skip-benchmark`.

When prompts are left out, the verdict is a real result for your other prompts. A note on stderr names the prompts that were left out, the human verdict has a line `Left out:`, and the JSON object lists them in `placeholder_prompts`. `anseo prompt run` makes no such check: it sends every prompt in the file as it is, the example text included, and it runs with the placeholder brand too. Replace or delete the example prompt before you use it.

**What init writes to an existing `anseo.yaml`.** Only on an interactive terminal, and only the three edits above: the value on the `name:` line under `brand:`, the `text:` of the example prompt (together with its "Example placeholder" `description:` line), and the empty list under `providers:`. Each edit changes only those lines. What follows an old value on its line, spacing and comment, is kept, so every comment of the file is kept, word for word. One comment can move: a comment after a `[]` that stands on a line of its own under `providers:` is put on its own line above the new entries.

If the file's layout does not allow such an edit, the file is written again as a whole, the way `anseo prompt add` writes it: every value is kept, the comments are lost, the layout is new, and init says so on stderr. Examples of such layouts: an inline `brand: {…}` mapping; a brand name or prompt text that continues on a second line, or that uses an anchor or a tag; a prompt whose first key is not `name:`, or that is written inline (`- {name: …, text: …}`); no `providers:` key at all. These are examples, not a complete list. The rule is: init keeps the comments when it can change the lines concerned alone and the result reads back as exactly the intended configuration; in every other case it rewrites the file and tells you.

Either way the new contents are written to a temporary file in the same directory, which then replaces `anseo.yaml` in one step, so an interrupted write leaves the old file. The file keeps its permissions; if `anseo.yaml` is a symbolic link, the file it points to is replaced and the link stays. A file that you may not write, or a directory in which no file can be created, is not changed: the brand and question edits then stop with exit 64 before a key is asked for, and the providers edit prints a warning and the block to add, and the benchmark runs.

**Stored keys and the brand name.** A stored key belongs to a project, and the project is identified by `brand.name` (case and surrounding spaces do not matter). So set `brand.name` first and run `anseo login <provider>` after it. If you change `brand.name` later, the stored key stays with the old project: `anseo init` and `anseo prompt run` no longer find it. Store it again with `anseo login <provider>` after the change, or give the key in its environment variable, which is not tied to a project. The old entry stays in the secret store. A key stored without a project (`anseo login` run in a directory without `anseo.yaml`) is used by every project.

**How the verdict is computed.** A *cell* is one call: one prompt on one provider with one model. A failed cell is a missing measurement and is left out of every percentage. The brand or a competitor is *visible* in a cell when the answer contains its `name` or one of its `variants` — a plain substring match that ignores case, the same matching the stored mention data uses. It is not a whole-word match: "Acme" also matches inside "Acmeville", and a brand "Beta" also matches an answer that only names the competitor "Beta Cloud". Choose names and variants that are distinctive enough.

| Value | Definition |
|---|---|
| **brand** | `brand.name`. |
| **visibility** | Succeeded cells in which the brand is visible, as a percentage of succeeded cells. No value (not 0 %) when no cell succeeded. |
| **win / loss** | Compares the brand's visible-cell count with the highest count of any entry in `competitors:`. **Win**: the brand is visible at least once and strictly ahead of every competitor. **Tie**: visible and level with the best competitor. **Loss**: behind a competitor, or not visible at all (even if no competitor is visible either). **Not rated** when `competitors:` is empty. |
| **blind spot** | The prompt with the lowest brand visibility, among prompts that got at least one answer and are below 100 %. Ties: the prompt with more answers, then the one declared first. None when the brand is in every answer. Lists the providers whose answers to that prompt left the brand out. |
| **top rival** | The competitor visible in the most succeeded cells (at least one). Ties: the one listed first in `competitors:`. None when there is no competitor or none was mentioned. |
| **cells** | How many cells ran, succeeded and failed. When some failed, the verdict is marked partial and the percentages cover only the cells that answered. |

**`--json`.** Whenever init itself runs, stdout holds one JSON object on one line, whatever the outcome; stderr keeps everything for people: messages, every question, and the output of the processes init starts (`docker compose`). One exception: a command line the argument parser rejects (an unknown flag, `--force` together with `--no-overwrite`, a value that is not a number) never reaches init. Stdout is then empty, the usage error is on stderr and the exit code is 2. (`--help` prints the help text on stdout.) Three shapes, told apart by `status`:

```jsonc
// The benchmark ran: "ok" (at least one cell succeeded) or "failed" (none did)
{
  "status": "ok",
  "tier": 0,
  "source": "live",              // "live" | "mock" | "mixed": who answered the cells
  "brand": "Acme",
  "placeholder_prompts": [],     // names of the prompts left out because they hold the scaffold's example text,
                                 // in file order: not sent, not stored, in no figure
  "visibility": 50.0,            // percent, one decimal; null when no cell succeeded
  "win": false,                  // true only for a win; null when not rated or no cell succeeded
  "outcome": "loss",             // "win" | "tie" | "loss" | "no_competitors" | null
  "blind_spot": {                // or null
    "prompt": "pricing", "visibility": 0.0,
    "visible_cells": 0, "succeeded_cells": 2, "providers": ["openai", "anthropic"]
  },
  "top_rival": { "name": "Beta", "visibility": 75.0, "visible_cells": 3 },   // or null
  "cells": { "total": 4, "succeeded": 4, "failed": 0, "visible": 2 },
  "partial": false,              // true when some, but not all, cells failed
  "failures": [],                // one {prompt, provider, model, error_kind} per failed cell
  "storage": { "status": "stored", "runs": 4 },   // "stored" | "not_configured" | "failed"
  "config": {                    // what this run did to anseo.yaml
    "brand_written": false,      // brand.name was written
    "prompts_written": [],       // prompts whose example text was replaced by the question typed in this run
    "providers_added": [],       // providers written to the empty providers: list
    "providers_to_add": []       // used here but not in the file: add them before `anseo prompt run`
  }
}

// No benchmark by design: --skip-benchmark …
{ "status": "skipped", "tier": 0, "reason": "skip_benchmark",
  "next_steps": ["set brand, prompts and providers in anseo.yaml",
                 "anseo login <provider>", "anseo prompt run"] }
// … or Tier 1/2
{ "status": "skipped", "tier": 2, "reason": "tier_has_web_onboarding",
  "next_steps": ["finish the setup in the web onboarding (URL and code are on stderr)"] }

// The scaffold's placeholder text is all there is to measure: nothing was sent or stored
{ "status": "error",
  "error": { "kind": "placeholder_text", "exit_code": 64, "message": "…",
             "placeholder_brand": true,                    // brand.name is still "Your Brand"
             "placeholder_prompts": ["example-prompt"],    // prompts that hold the example text
             "env_vars": ["OPENAI_API_KEY"], "providers": ["openai"] } }   // where a key can be given
// Any other error before a verdict exists (scaffold refused, sentinel mismatch, no key, …)
{ "status": "error",
  "error": { "kind": "no_provider_key", "exit_code": 66, "message": "…",
             "env_vars": ["OPENAI_API_KEY"], "providers": ["openai"] } }
```

`error.kind` is `placeholder_text`, `no_provider_key` (these two have `env_vars` and `providers`: the variables and providers a key can be given for; for `placeholder_text` they do not say whether a key is configured), `no_prompts`, or the error class: `config`, `auth`, `provider`, `data`, `internal`. Failed cells carry the error kind only, never the provider's message, which can echo part of a key. A database connection error names the database without its password.

**Exit codes.**

| Code | Meaning |
|---|---|
| 0 | Verdict produced (at least one cell succeeded, runs stored if `DATABASE_URL` is set); or the benchmark was skipped; or Tier 1/2 handed off. |
| 2 | The benchmark ran and no cell succeeded: the verdict (with the counts, without percentages) is still printed. Also the argument parser's code for an invalid command line: then init did not run and stdout is empty. |
| 64 | Configuration: refused overwrite, invalid `anseo.yaml`, only placeholder text to measure and nobody to ask (a new project with `--yes` or without a terminal), no brand name entered, no first question entered, `anseo.yaml` could not be read or written for the brand or question edit, no prompts, only plugin providers, sentinel mismatch, `docker compose` failed, backend not healthy in time. |
| 66 | No provider key and no way to ask for one, in a project with your own brand and prompt; an empty key; the key could not be stored or read back; the secret store failed. |
| 70 | The verdict was produced but storing the runs failed (`storage.status` is `failed`). |

- **Use cases:** start a project and see a first result (`anseo init` on a terminal, answering `0` at the tier question); provision in CI with a key in the environment (commit an `anseo.yaml` with your brand, prompts and providers, then run `OPENAI_API_KEY=… anseo init --yes --json` in that directory; without such a file it exits 64); scaffold only (`anseo init --yes --skip-benchmark`, add `--no-overwrite` to protect an existing `.gitignore` / `README.md`).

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
| `anseo mcp status` | Probe a running server | `--base-url <URL>` (default `http://127.0.0.1:7071`) |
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

Multi-project management. All verbs require `DATABASE_URL`. See ADR-004 for the project-selection precedence (`--project` > `ogeo project use` marker > `anseo.yaml` brand > sole active project).

| Command | Purpose | Key flags |
|---|---|---|
| `anseo project list` | List active (non-archived) projects | `--json` (machine-readable) |
| `anseo project create <brand>` | Create a project from a brand name | `--variant <NAME>` (repeatable) `--site-url <URL>` |
| `anseo project use <project>` | Select a project as the working-dir default (writes `.opengeo/selected-project`) | — |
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
