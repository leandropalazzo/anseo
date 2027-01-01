# anseo

**Audit a website for AI readiness, `llms.txt` and AI-crawler meta directives from your terminal. The audit needs no signup, API keys or database.**

```bash
npx anseo audit https://example.com
```

Anseo crawls the site (same-origin, 25 pages by default) and scores how easily AI answer engines and coding agents can identify, extract and corroborate its content. It prints a 0–100 score and the rules that failed on each page.

## Commands

```bash
npx anseo audit https://example.com                      # human-readable report
npx anseo audit https://example.com --format json        # JSON for agents and CI
npx anseo audit https://example.com --max-pages 50       # crawl more pages
npx anseo audit https://example.com --fail-on high       # exit 1 if a high-severity rule is violated
npx anseo audit https://example.com --fail-on identity.llms_txt
npx anseo audit --help
```

`anseo audit` accepts an `http://` or `https://` page URL, a `file://` URL, or the path of a local HTML file. To audit from a sitemap, use a local copy (a `.xml` file, or a file that contains `<urlset`): a sitemap URL that is served as XML fails with exit code 65, because the audit accepts only HTML responses.

The audit checks 10 open rules in three groups:

| Group | Rule ids |
| --- | --- |
| Identity | `identity.schema_org_json_ld`, `identity.canonical_url`, `identity.site_name`, `identity.llms_txt` |
| Extractability | `extractability.answer_blocks`, `extractability.question_headings`, `extractability.semantic_sections` |
| Corroboration | `corroboration.outbound_links`, `corroboration.named_sources`, `corroboration.source_context` |

`identity.llms_txt` passes when `/llms.txt` returns a 2xx response, or when the page has a `<meta name="robots">` tag and a crawler token such as `noai` or `gptbot` appears anywhere in its HTML. The audit does not read `robots.txt`.

The same binary also has early commands for tracking a brand in LLM answers. `anseo init` creates the project files; in an interactive terminal it can also start a local server or Docker Compose. `anseo prompt run` sends your prompts to the configured providers (needs provider keys; runs are saved only when `DATABASE_URL` points to PostgreSQL). `anseo report generate` needs `DATABASE_URL` and shows mention sentiment only for runs made or ingested through the Anseo API, or made by its scheduled worker. Runs saved by `anseo prompt run` have no extracted mentions, so they add nothing to the report, and the report's run totals always show 0 in this version. `anseo check visibility` is not available yet: it evaluates nothing and always exits with code 2, so do not use it in CI. See the [CLI manual](https://anseo.ai/docs/cli).

## How this package works

This package is a small Node.js launcher with no dependencies. On first run it downloads the prebuilt `anseo` binary for your platform from the matching [GitHub Release](https://github.com/leandropalazzo/anseo/releases) and verifies the archive's SHA-256 against that release's `SHA256SUMS`. It refuses to run anything if the checksum file or entry is missing or does not match. Later runs reuse the cached binary without downloading the archive again, but each run fetches that release's `SHA256SUMS` and refuses to run the cached binary unless it still matches. A cached run therefore needs network access. Set `ANSEO_BINARY_PATH` to run a local binary without any download.

The checksum comes from the same place as the archive, so it detects corrupted or altered downloads, not a compromised release or mirror.

| Platform | Release target |
| --- | --- |
| macOS Apple Silicon | `aarch64-apple-darwin` |
| macOS Intel | `x86_64-apple-darwin` |
| Linux x64 | `x86_64-unknown-linux-musl` |
| Linux arm64 | `aarch64-unknown-linux-musl` |

On other platforms the launcher exits with instructions for building from source.

| Variable | Purpose |
| --- | --- |
| `ANSEO_VERSION` | Download a specific release version instead of the one matching this package |
| `ANSEO_CACHE_DIR` | Cache root (default `$XDG_CACHE_HOME/anseo` or `~/.cache/anseo`) |
| `ANSEO_BINARY_PATH` | Run a local `anseo` binary instead of downloading |
| `ANSEO_MCP_BIN` | Use a local `anseo-mcp` binary for `mcp serve` |
| `ANSEO_DOWNLOAD_BASE` | Mirror URL that holds the release assets and `SHA256SUMS` (HTTPS; HTTP only on localhost) |

Requires Node.js 18 or newer. The launcher does not read `HTTP_PROXY` or `HTTPS_PROXY` itself; behind a proxy, download the binary another way and set `ANSEO_BINARY_PATH`.

## MCP server

`npx anseo mcp serve` also fetches and verifies `anseo-mcp`, the Model Context Protocol server, and runs it over stdio. An MCP client entry:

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

The `audit` tool runs inside the server, with no API, database or key unless `persist` is true. `search_benchmarks` calls the public benchmark service. The other tools need a local Anseo API (`anseo serve`) and `ANSEO_API_KEY`. `ANSEO_API_URL` (default `http://127.0.0.1:8080`) and `ANSEO_PROJECT_ID` (default `default`) are optional. Setup: [MCP guide](https://anseo.ai/docs/mcp).

## Links

- Website: https://anseo.ai
- AI-Readiness Benchmark: https://anseo.ai/benchmark
- Source (MIT): https://github.com/leandropalazzo/anseo

## License

MIT
