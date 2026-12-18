# Anseo Open-Core Boundary

**Canonical definition per ADR-007 (2026-06-03). Both `docs/CONTRIBUTING.md` and `README.md` reference this file — edit here, not there.**

---

## MIT OSS Core (`anseo` — public)

Everything needed to run a fully capable single-operator, multi-project Anseo deployment is MIT-licensed and lives in the public `anseo` repo:

- Data collection, prompt execution, and provider adapters
- Mention and citation extraction
- GEO analytics (Postgres query layer; ClickHouse via opt-in plugin)
- Crawler ingest and audit heuristics
- GEO recommendations engine (all ten kinds, including LLM-assisted)
- Multi-project support (`anseo project` verbs, `X-Anseo-Project` header, per-project secret keying)
- `anseo serve` (Tier-1 single-binary turnkey: embedded Postgres, in-process worker, static dashboard, MCP HTTP/SSE)
- Plugin host and marketplace OSS surface (manifest, ed25519 TOFU signing, capability catalog)
- TypeScript and Python SDKs (generated from the wire-schema OpenAPI spec)
- All CLI commands, the REST `/v1` API, scheduling, webhooks, and the MCP server

## PRIVATE (`anseo-internal` overlay only)

The following surfaces are Pro/cloud-only and never appear in the public repo:

- Pro crates: multi-org RLS isolation, RBAC (5-role), SSO/MFA, per-org KMS, Stripe billing, agency white-label/client portals, audit/DR
- Premium hallucination and brand-accuracy verdict surfaces
- Cloud infrastructure (`infra-cloud/`: Terraform, Kubernetes manifests, cloud-provider config)
- BMad planning/tooling (`_bmad/`, `_bmad-output/`, `.claude/skills/`)
- Internal docs (`docs-internal/`)

## Structural guarantee

OSS-builds-without-Pro is a **compile-time structural property**, not a vigilance exercise. No OSS crate in the public repo names a Pro crate — a missing Pro crate is a compile error, not a silent missing feature. The leak-check CI gate (Epic 38.2) is release-blocking.

**Dependency and path deny list.** `scripts/open-core/deny.txt` lists every Pro crate (as `dep:<name>`) and every Pro source path (as a glob) that must not appear in the public repo. `scripts/check-open-core-boundary.sh --check` runs this guard on every CI push. Any deny-list entry that currently exists in the repo must have a matching line in `scripts/open-core/pending-removal.txt`, tagged with the story that removes it; the guard rejects stale ledger entries (item gone from repo but ledger line still present) so the ledger tracks reality. The guard switches to `--enforce` mode (failing on any non-empty ledger) in story 57.15. Two in-tree Rust integration tests (`apps/api/tests/open_core_boundary.rs`, `crates/storage/tests/open_core_boundary.rs`) provide a second, always-compiled layer of the same check.

**Internal-docs guard.** `docs-internal/` must never be tracked in the public repo. `.gitignore` lists it, and
`scripts/check-no-docs-internal.sh` enforces it: the `docs-internal-guard` CI job (authoritative) and the
`.githooks/pre-commit` hook (install with `bash scripts/install-githooks.sh`) both fail on any tracked/staged path under a
`docs-internal/` directory.

`docs/manual/_full-overlay/` (the workspace-full operator manual) is private-only too and is covered by the same guard.
