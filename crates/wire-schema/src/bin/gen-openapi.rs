//! Phase 2 Story 12.1 / 12.3 — OpenAPI generator.
//!
//! Writes a stable `openapi.json` to stdout describing the Phase 2
//! `/v1/*` REST surface. This is the substrate the Story 12.3 SDK
//! codegen pipeline consumes; the byte-equal output of this binary is
//! what `infra/codegen/tests/drift.sh` will compare against committed
//! `crates/wire-schema/openapi.json`.
//!
//! Current scope: hand-rolled minimal spec describing the routes that
//! exist on main today (`/v1/runs`, `/v1/citations/summary`,
//! `/v1/visibility/trend`, `/v1/healthz`, `/v1/prompt-runs`,
//! `/v1/projects/:project_id/events`). A future round wires `utoipa`
//! annotations on every handler so the spec is generated from the
//! source-of-truth Rust types rather than hand-maintained.
//!
//! Usage: `cargo run -p anseo-wire-schema --bin gen-openapi`

#![recursion_limit = "512"]

use serde_json::json;

fn main() {
    let spec = build_spec();
    let pretty = serde_json::to_string_pretty(&spec).expect("json serialization");
    println!("{pretty}");
}

fn build_spec() -> serde_json::Value {
    let mut spec = json!({
        "openapi": "3.0.3",
        "info": {
            "title": "Anseo Public REST API",
            "version": "0.3.1",
            "description": "Phase 2 v1 surface — read endpoints, prompt run submission, and the SSE event stream. Auth: X-Anseo-API-Key header carrying an `anseo_<32 chars>` key. Story 0.11 (Phase 3 substrate) adds the optional X-Anseo-Project header — Phase 2 accepts it for forward compatibility; Phase 4 will require it. Story 15.1 adds three `/v1/setup/*` endpoints (deployment UX substrate)."
        },
        "servers": [
            {
                "url": "https://api.anseo.ai",
                "description": "Hosted production"
            },
            {
                "url": "http://127.0.0.1:8788",
                "description": "Local Compose stack"
            }
        ],
        "security": [
            { "ApiKeyAuth": [] }
        ],
        "components": {
            "parameters": {
                "ResolvedProjectHeader": {
                    "name": "X-Anseo-Project",
                    "in": "header",
                    "required": false,
                    "schema": { "type": "string" },
                    "description": "Identifies the target project. An unknown or ambiguous value returns 404 `project_not_found`. If the header is omitted and there is not exactly one active project, the request also returns 404 `project_not_found`."
                },
                "ProjectHeader": {
                    "name": "X-Anseo-Project",
                    "in": "header",
                    "required": false,
                    "schema": { "type": "string" },
                    "description": "Story 0.11 substrate (Phase 3 decision L2). Identifies the target project. Phase 2 single-project deployments accept the header for forward-compatibility: the value must equal the configured project name (case-insensitive after trim) or the reserved sentinel `default`. Mismatching values return 403 `project_not_found`. Absent header is accepted in Phase 2 (with a one-time per-process WARN log) and will become required in Phase 4 multi-project mode."
                }
            },
            "securitySchemes": {
                "ApiKeyAuth": {
                    "type": "apiKey",
                    "in": "header",
                    "name": "X-Anseo-API-Key"
                }
            },
            "responses": {
                "Unauthorized": {
                    "description": "Missing, malformed, or revoked X-Anseo-API-Key. The body shape is intentionally opaque so an unauthenticated caller cannot distinguish 'wrong key' from 'auth backend down'.",
                    "content": {
                        "application/json": {
                            "schema": { "$ref": "#/components/schemas/Error" }
                        }
                    }
                }
            },
            "schemas": {
                "Error": {
                    "type": "object",
                    "required": ["error", "message"],
                    "properties": {
                        "error": { "type": "string" },
                        "message": { "type": "string" }
                    }
                },
                "RunListResponse": {
                    "type": "object",
                    "properties": {
                        "runs": { "type": "array", "items": { "type": "object" } }
                    }
                },
                "OperatorEntity": {
                    "type": "object",
                    "description": "Story 48.4 — an entity (claimed brand) as seen by the operator entity-admin surface.",
                    "required": ["domain", "display_name", "role", "claim_status", "created_at", "updated_at"],
                    "properties": {
                        "domain": { "type": "string" },
                        "display_name": { "type": "string" },
                        "role": { "type": "string", "enum": ["brand", "source", "both"] },
                        "claim_status": { "type": "string", "enum": ["unclaimed", "pending", "verified", "revoked", "pending_conflict"] },
                        "verified_at": { "type": "string", "format": "date-time", "nullable": true },
                        "verification_method": { "type": "string", "enum": ["dns_txt", "email_magic_link", "manual_override"], "nullable": true },
                        "grace_period_start": { "type": "string", "format": "date-time", "nullable": true },
                        "created_at": { "type": "string", "format": "date-time" },
                        "updated_at": { "type": "string", "format": "date-time" }
                    }
                },
                "OperatorVerificationAttempt": {
                    "type": "object",
                    "description": "Story 48.4 — one row of an entity's append-only verification attempt history.",
                    "required": ["id", "method", "state", "expires_at", "created_at"],
                    "properties": {
                        "id": { "type": "string", "format": "uuid" },
                        "method": { "type": "string" },
                        "state": { "type": "string" },
                        "expires_at": { "type": "string", "format": "date-time" },
                        "consumed_at": { "type": "string", "format": "date-time", "nullable": true },
                        "created_at": { "type": "string", "format": "date-time" }
                    }
                },
                "OperatorEntityDetail": {
                    "type": "object",
                    "description": "Story 48.4 — entity detail: the OperatorEntity fields plus its verification_attempts (newest-first).",
                    "required": ["domain", "verification_attempts"],
                    "properties": {
                        "domain": { "type": "string" },
                        "display_name": { "type": "string" },
                        "role": { "type": "string" },
                        "claim_status": { "type": "string" },
                        "verified_at": { "type": "string", "format": "date-time", "nullable": true },
                        "verification_method": { "type": "string", "nullable": true },
                        "grace_period_start": { "type": "string", "format": "date-time", "nullable": true },
                        "created_at": { "type": "string", "format": "date-time" },
                        "updated_at": { "type": "string", "format": "date-time" },
                        "verification_attempts": { "type": "array", "items": { "$ref": "#/components/schemas/OperatorVerificationAttempt" } }
                    }
                },
                "OperatorConsentRecord": {
                    "type": "object",
                    "description": "Story 49.0 — one row of the OSS-owned benchmark_consent ledger as seen by the Plane-1 operator read.",
                    "required": ["id", "project_id", "event", "tier", "terms_version", "created_at"],
                    "properties": {
                        "id": { "type": "string", "format": "uuid" },
                        "project_id": { "type": "string" },
                        "event": { "type": "string", "enum": ["optin", "optout"] },
                        "tier": { "type": "string", "enum": ["anonymous", "brand_visibility"] },
                        "terms_version": { "type": "string" },
                        "actor": { "type": "string", "nullable": true },
                        "note": { "type": "string", "nullable": true },
                        "created_at": { "type": "string", "format": "date-time" }
                    }
                },
                "OperatorConsentEvent": {
                    "type": "object",
                    "description": "Story 49.0 — an opt-in/opt-out event projected from benchmark_consent (event + terms_version + timestamp).",
                    "required": ["id", "project_id", "event", "tier", "terms_version", "created_at"],
                    "properties": {
                        "id": { "type": "string", "format": "uuid" },
                        "project_id": { "type": "string" },
                        "event": { "type": "string", "enum": ["optin", "optout"] },
                        "tier": { "type": "string", "enum": ["anonymous", "brand_visibility"] },
                        "terms_version": { "type": "string" },
                        "created_at": { "type": "string", "format": "date-time" }
                    }
                },
                "OperatorBenchmarkGate": {
                    "type": "object",
                    "description": "Story 49.0 (D2) — the OSS-owned terms-finalize gate (source of truth; read WITHOUT anseo_admin).",
                    "required": ["terms_finalized", "terms_version", "density_floor"],
                    "properties": {
                        "terms_finalized": { "type": "boolean" },
                        "terms_version": { "type": "string" },
                        "density_floor": { "type": "integer" },
                        "updated_by": { "type": "string", "nullable": true },
                        "updated_at": { "type": "string", "format": "date-time", "nullable": true }
                    }
                },
                "PluginStatus": {
                    "type": "object",
                    "description": "Story 41.2 — runtime activation status of one installed plugin, as resolved at `anseo serve` boot. `anseo plugin list` renders the same fields.",
                    "required": ["id", "version", "kind", "status"],
                    "properties": {
                        "id": { "type": "string", "description": "Plugin id (`namespace/name`)." },
                        "version": { "type": "string" },
                        "kind": { "type": "string", "enum": ["provider", "extractor", "analytics", "output-format", "unknown"] },
                        "status": { "type": "string", "enum": ["loaded", "skipped", "load_error"] },
                        "reason": { "type": "string", "description": "Human-readable reason for a `skipped` / `load_error` outcome; absent when `loaded`." }
                    }
                },
                "SuitePromptSummary": {
                    "type": "object",
                    "description": "Story 40.5 — one canonical GEO benchmark prompt slug exposed for instrumentation parity helpers.",
                    "required": ["slug", "version", "description"],
                    "properties": {
                        "slug": { "type": "string" },
                        "version": { "type": "string" },
                        "description": { "type": "string" }
                    }
                },
                "VisibilityTrendResponse": {
                    "type": "object",
                    "properties": {
                        "points": { "type": "array", "items": { "type": "object" } }
                    }
                },
                "CitationSummaryResponse": {
                    "type": "object",
                    "properties": {
                        "domains": { "type": "array", "items": { "type": "object" } }
                    }
                },
                "CreatePromptRunRequest": {
                    "type": "object",
                    "required": ["prompt_name", "provider"],
                    "properties": {
                        "prompt_name": { "type": "string", "description": "Slug-safe prompt identifier declared in anseo.yaml." },
                        "provider": {
                            "type": "string",
                            "enum": ["openai", "anthropic", "gemini", "perplexity", "grok", "mistral", "openrouter", "mock"]
                        },
                        "triggered_by": { "type": "string", "nullable": true },
                        "request_parameters": {
                            "type": "object",
                            "additionalProperties": true,
                            "description": "Optional provider parameters. Only numeric temperature, top_p and seed, max_tokens (also max_output_tokens or maxOutputTokens; capped at 1024) and the web_search or grounding switches are forwarded; other keys are ignored. A search tool in `tools` or a google_search key turns search on, but `tools` itself is never forwarded. Search is billed at the search tier and rejected for models without one."
                        },
                        "credential_mode": {
                            "nullable": true,
                            "type": "string",
                            "enum": ["auto", "managed", "byo_key"],
                            "description": "`auto` (default, same as omitting this field) uses the org's stored BYO key when present (Agency/Enterprise only), otherwise falls back to managed pricing; fails closed if a stored BYO key exists but the org's plan was downgraded. `managed` forces managed pricing regardless of any stored BYO key. `byo_key` explicitly requires the org's stored BYO key (Agency/Enterprise only); fails if no key is stored."
                        }
                    }
                },
                "ComparisonsResponse": {
                    "type": "object",
                    "description": "Story 0.8 `GET /v1/comparisons` matrix payload — mirrors the MCP CompareBrandsOutput shape (architecture-phase3-mcp-server.md §3.3). Determinism contract: rows ordered (prompt_name ASC, provider ASC); cells ordered [brand, ...competitors_in_caller_order]; absent subjects carry ranking:null (NOT omitted).",
                    "required": ["window", "brand", "competitors", "rows", "trace_id"],
                    "properties": {
                        "window": { "type": "string", "enum": ["7d", "30d", "all"] },
                        "brand": { "type": "string" },
                        "competitors": { "type": "array", "items": { "type": "string" } },
                        "rows": { "type": "array", "items": { "$ref": "#/components/schemas/ComparisonRow" } },
                        "trace_id": { "type": "string" }
                    }
                },
                "ComparisonRow": {
                    "type": "object",
                    "required": ["prompt_id", "prompt_name", "provider", "cells"],
                    "properties": {
                        "prompt_id": { "type": "string", "description": "ULID." },
                        "prompt_name": { "type": "string" },
                        "provider": { "type": "string" },
                        "cells": { "type": "array", "items": { "$ref": "#/components/schemas/ComparisonCell" } }
                    }
                },
                "ComparisonCell": {
                    "type": "object",
                    "required": ["subject", "mention_count"],
                    "properties": {
                        "subject": { "type": "string" },
                        "ranking": { "type": "integer", "nullable": true, "minimum": 1 },
                        "mention_count": { "type": "integer", "minimum": 0 }
                    }
                },
                "SetupStatus": {
                    "type": "object",
                    "description": "Story 15.1 — best-effort status probe across all deployment surfaces. Always returned 200; individual sections carry `state: \"unknown\"` + an `error` string on failure (per-probe timeout: 1s; 500ms for Docker).",
                    "required": ["postgres", "clickhouse", "worker", "webhook_target", "api_keys", "docker"],
                    "properties": {
                        "postgres": {
                            "type": "object",
                            "required": ["state"],
                            "properties": {
                                "state": { "type": "string", "enum": ["healthy", "degraded", "unknown"] },
                                "schema_version": { "type": "integer", "nullable": true },
                                "row_count_estimate": { "type": "integer", "nullable": true },
                                "last_write_at": { "type": "string", "format": "date-time", "nullable": true },
                                "error": { "type": "string" }
                            }
                        },
                        "clickhouse": {
                            "type": "object",
                            "required": ["state"],
                            "properties": {
                                "state": { "type": "string", "enum": ["healthy", "degraded", "not_configured", "unknown"] },
                                "url": { "type": "string", "nullable": true },
                                "row_count": { "type": "integer", "nullable": true },
                                "etl_lag_seconds": { "type": "number", "nullable": true },
                                "error": { "type": "string" }
                            }
                        },
                        "worker": {
                            "type": "object",
                            "required": ["state"],
                            "properties": {
                                "state": { "type": "string", "enum": ["running", "stopped", "unknown"] },
                                "uptime_seconds": { "type": "integer", "nullable": true },
                                "queue_depth": { "type": "integer", "nullable": true },
                                "error": { "type": "string" }
                            }
                        },
                        "webhook_target": {
                            "type": "object",
                            "required": ["configured"],
                            "properties": {
                                "configured": { "type": "boolean" },
                                "last_delivery_at": { "type": "string", "format": "date-time", "nullable": true },
                                "last_status": { "type": "string", "nullable": true },
                                "error": { "type": "string" }
                            }
                        },
                        "api_keys": {
                            "type": "array",
                            "items": {
                                "type": "object",
                                "required": ["provider", "configured"],
                                "properties": {
                                    "provider": { "type": "string" },
                                    "configured": { "type": "boolean" },
                                    "last_used_at": { "type": "string", "format": "date-time", "nullable": true }
                                }
                            }
                        },
                        "docker": {
                            "type": "object",
                            "required": ["present"],
                            "properties": {
                                "present": { "type": "boolean" },
                                "version": { "type": "string", "nullable": true },
                                "error": { "type": "string" }
                            }
                        }
                    }
                },
                "ClickHouseInstallAccepted": {
                    "type": "object",
                    "description": "Story 15.1 — 202 response from POST /v1/setup/clickhouse/install. `install_id` is a ULID the caller can use to subscribe to the SSE progress stream. MOCK in 15.1; real Docker calls land in Story 15.3.",
                    "required": ["install_id", "stream"],
                    "properties": {
                        "install_id": { "type": "string", "description": "ULID identifying the install." },
                        "stream": { "type": "string", "description": "Path to the SSE progress stream." }
                    }
                },
                "ClickHouseInstallEvent": {
                    "type": "object",
                    "description": "Story 15.1 — one frame of the SSE install stream. Step ordering: docker_detected → image_pulling → container_starting → provisioning_user → applying_migrations → running_parity_test → complete.",
                    "required": ["step", "progress", "log_line", "at"],
                    "properties": {
                        "step": { "type": "string", "enum": ["docker_detected", "image_pulling", "container_starting", "provisioning_user", "applying_migrations", "running_parity_test", "complete"] },
                        "progress": { "type": "number", "minimum": 0.0, "maximum": 1.0 },
                        "log_line": { "type": "string" },
                        "at": { "type": "string", "format": "date-time" }
                    }
                },
                "CreatePromptRunResponse": {
                    "type": "object",
                    "required": ["status", "run_id", "project_id", "prompt_name", "provider", "dispatched_at"],
                    "properties": {
                        "status": { "type": "string" },
                        "run_id": { "type": "string" },
                        "project_id": { "type": "string" },
                        "prompt_name": { "type": "string" },
                        "provider": { "type": "string" },
                        "dispatched_at": { "type": "string", "format": "date-time" }
                    }
                },
                "Recommendation": {
                    "type": "object",
                    "description": "Story 19.6 — a stored GEO Recommendation (architecture-phase3-geo-recommendations.md §8 wire shape) plus its DB lifecycle `state`.",
                    "required": ["id", "project_id", "kind", "severity", "confidence_band", "state", "summary", "payload", "traceability", "reproducibility", "tags", "generated_at", "engine_version"],
                    "properties": {
                        "id": { "type": "string", "description": "ULID." },
                        "project_id": { "type": "string", "description": "ULID." },
                        "kind": { "type": "string" },
                        "severity": { "type": "string" },
                        "confidence_band": { "type": "string" },
                        "state": { "type": "string", "enum": ["generated", "surfaced", "acknowledged", "acted", "measured", "dismissed", "stale"] },
                        "summary": { "type": "string" },
                        "payload": { "type": "object" },
                        "traceability": { "type": "object" },
                        "reproducibility": {
                            "type": "object",
                            "required": ["class"],
                            "properties": {
                                "class": { "type": "string" },
                                "note": { "type": "string", "nullable": true }
                            }
                        },
                        "tags": { "type": "array", "items": { "type": "string" } },
                        "generated_at": { "type": "string", "format": "date-time" },
                        "engine_version": { "type": "string" }
                    }
                },
                "RecommendationListResponse": {
                    "type": "object",
                    "description": "Story 19.6 — cursor-paginated active recommendations. `next_cursor` is null on the last page.",
                    "required": ["items", "next_cursor"],
                    "properties": {
                        "items": { "type": "array", "items": { "$ref": "#/components/schemas/Recommendation" } },
                        "next_cursor": { "type": "string", "nullable": true, "description": "Opaque cursor for the next page; null when no further pages remain." }
                    }
                },
                "GenerateRecommendationsAccepted": {
                    "type": "object",
                    "description": "Story 19.6 — 202 response from POST /v1/recommendations/generate. Per the Phase 2 async-write pattern, `status_url` points at the list endpoint where the results are readable.",
                    "required": ["status", "generated_count", "inserted_count", "status_url"],
                    "properties": {
                        "status": { "type": "string" },
                        "generated_count": { "type": "integer", "minimum": 0 },
                        "inserted_count": { "type": "integer", "minimum": 0 },
                        "status_url": { "type": "string" }
                    }
                },
                "TransitionRecommendationRequest": {
                    "type": "object",
                    "description": "Story 19.6 — lifecycle transition (Story 19.4 state machine). Illegal edges return 409.",
                    "required": ["to"],
                    "properties": {
                        "to": { "type": "string", "enum": ["surfaced", "acknowledged", "acted", "measured", "dismissed", "stale"] },
                        "note": { "type": "string", "nullable": true },
                        "evidence_url": { "type": "string", "nullable": true }
                    }
                },
                "TransitionRecommendationResponse": {
                    "type": "object",
                    "required": ["recommendation", "warnings"],
                    "properties": {
                        "recommendation": { "$ref": "#/components/schemas/Recommendation" },
                        "warnings": { "type": "array", "items": { "type": "object" } }
                    }
                },
                "Sm14MetricResponse": {
                    "type": "object",
                    "description": "Story 19.5 — SM-14 adoption metric. `rate` is null when the denominator is zero.",
                    "required": ["numerator", "denominator"],
                    "properties": {
                        "numerator": { "type": "integer" },
                        "denominator": { "type": "integer" },
                        "rate": { "type": "number", "nullable": true }
                    }
                }
            }
        },
        "paths": {
            "/v1/site-events": {
                "post": {
                    "operationId": "ingestSiteEvent",
                    "summary": "Story 47.1 — public, unauthenticated privacy-safe site-event ingest. No API key required (the public site posts directly). No PII stored: no IP column, no user IDs; session_id is an ephemeral per-visit UUID. Unknown event_type values are silently dropped with 204 to prevent allowlist enumeration. Rate-limited 60/min per IP at the edge (IP never persisted).",
                    "x-anseo-public": true,
                    "security": [],
                    "requestBody": {
                        "required": true,
                        "content": {
                            "application/json": {
                                "schema": {
                                    "type": "object",
                                    "required": ["event_type", "session_id"],
                                    "properties": {
                                        "event_type": { "type": "string", "description": "Must be one of the 10-event taxonomy: page_view, leaderboard_view, brand_profile_view, contribute_start, contribute_step, contribute_complete, verify_start, verify_complete, verify_fail, badge_embed_view. Unknown values are silently dropped (204)." },
                                        "session_id": { "type": "string", "format": "uuid", "description": "Ephemeral per-visit UUID generated client-side; not linked to identity." },
                                        "path": { "type": "string", "description": "Site-relative path." },
                                        "referrer": { "type": "string", "description": "Referrer domain only (never a full URL)." },
                                        "properties": { "type": "object", "description": "Event-specific properties per the taxonomy." }
                                    }
                                }
                            }
                        }
                    },
                    "responses": {
                        "204": { "description": "Accepted, or silently dropped (unknown event_type). No body either way." },
                        "429": { "description": "Per-IP rate limit (60/min) exceeded. The IP is not written to any DB table." }
                    }
                }
            },
            "/v1/comparisons": {
                "get": {
                    "operationId": "comparisons",
                    "summary": "Phase 3 Story 0.8 — deterministic brand-vs-competitors comparison matrix (substrate for MCP `compare_brands`).",
                    "parameters": [
                        { "$ref": "#/components/parameters/ProjectHeader" },
                        { "name": "brands", "in": "query", "required": true, "schema": { "type": "string", "description": "Comma-separated; 2..=6 entries. First entry is the subject brand; remainder are competitors in caller-declared order." } },
                        { "name": "prompts", "in": "query", "schema": { "type": "string", "description": "Comma-separated prompt names; default = all prompts for the project." } },
                        { "name": "providers", "in": "query", "schema": { "type": "string", "description": "Comma-separated provider names; default = all providers." } },
                        { "name": "window", "in": "query", "schema": { "type": "string", "enum": ["1d", "7d", "30d"], "default": "7d" } }
                    ],
                    "responses": {
                        "200": {
                            "description": "OK",
                            "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ComparisonsResponse" } } }
                        },
                        "400": {
                            "description": "Validation error (e.g. `brands` outside 2..=6, or unknown `window`).",
                            "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Error" } } }
                        },
                        "401": { "$ref": "#/components/responses/Unauthorized" }
                    }
                }
            },
            "/v1/healthz": {
                "get": {
                    "operationId": "healthz",
                    "summary": "Health probe",
                    "parameters": [
                        { "$ref": "#/components/parameters/ProjectHeader" }
                    ],
                    "responses": {
                        "200": {
                            "description": "OK",
                            "content": {
                                "text/plain": { "schema": { "type": "string", "example": "ok" } }
                            }
                        },
                        "401": { "$ref": "#/components/responses/Unauthorized" }
                    }
                }
            },
            "/v1/plugins": {
                "get": {
                    "operationId": "listPlugins",
                    "summary": "Story 41.2 — list installed plugins with their runtime activation status (loaded | skipped | load_error), as resolved at serve boot.",
                    "parameters": [
                        { "$ref": "#/components/parameters/ProjectHeader" }
                    ],
                    "responses": {
                        "200": {
                            "description": "OK",
                            "content": { "application/json": { "schema": { "type": "array", "items": { "$ref": "#/components/schemas/PluginStatus" } } } }
                        },
                        "401": { "$ref": "#/components/responses/Unauthorized" }
                    }
                }
            },
            "/v1/suite/prompts": {
                "get": {
                    "operationId": "listSuitePrompts",
                    "summary": "Story 40.5 — list the canonical GEO benchmark prompt slugs (`slug`, `version`, `description`) external instrumentation should reuse for comparable contribution cohorts. Operator-scoped global metadata; not gated by X-Anseo-Project.",
                    "responses": {
                        "200": {
                            "description": "OK",
                            "content": { "application/json": { "schema": { "type": "array", "items": { "$ref": "#/components/schemas/SuitePromptSummary" } } } }
                        },
                        "401": { "$ref": "#/components/responses/Unauthorized" }
                    }
                }
            },
            "/v1/marketplace/plugins": {
                "get": {
                    "operationId": "listMarketplacePlugins",
                    "summary": "Story 41.3 — live plugin registry catalog merged with installed state (drives the dashboard /marketplace page). Degrades to an empty list when the registry is offline so the UI renders its zero-state.",
                    "responses": {
                        "200": {
                            "description": "OK — { plugins: MarketplacePlugin[] }",
                            "content": { "application/json": { "schema": { "type": "object" } } }
                        },
                        "401": { "$ref": "#/components/responses/Unauthorized" }
                    }
                }
            },
            "/v1/analytics/site-overview": {
                "get": {
                    "operationId": "analyticsSiteOverview",
                    "summary": "Story 47.4 — operator analytics: public-site overview from the aggregate rollups — unique sessions per day, top-5 pages, and top-5 referrer domains over the selected window. Privacy-safe (no raw per-visitor rows). Operator-scoped; not gated by X-Anseo-Project. No MCP parity (operator-internal, not agent-facing).",
                    "parameters": [
                        {
                            "name": "period",
                            "in": "query",
                            "required": false,
                            "schema": { "type": "string", "enum": ["7d", "30d"] },
                            "description": "Trailing window. Defaults to 7d; any unsupported value clamps to 7d."
                        }
                    ],
                    "responses": {
                        "200": {
                            "description": "OK",
                            "content": { "application/json": { "schema": { "type": "object" } } }
                        },
                        "401": { "$ref": "#/components/responses/Unauthorized" }
                    }
                }
            },
            "/v1/analytics/funnels": {
                "get": {
                    "operationId": "analyticsFunnels",
                    "summary": "Story 47.4 — operator analytics: contribute funnel step counts + per-step drop-off (start → step → complete), verify funnel start/complete/fail counts by method (dns | email) with success rate, and daily badge-embed serves (last 30 d). Read entirely from the aggregate site-event rollups (privacy-safe by construction). Operator-scoped; not gated by X-Anseo-Project. No MCP parity (operator-internal, not agent-facing).",
                    "parameters": [
                        {
                            "name": "period",
                            "in": "query",
                            "required": false,
                            "schema": { "type": "string", "enum": ["7d", "30d"] },
                            "description": "Trailing window for the contribute + verify funnels. Defaults to 7d; any unsupported value clamps to 7d. Badge embeds are always last 30 d."
                        }
                    ],
                    "responses": {
                        "200": {
                            "description": "OK",
                            "content": { "application/json": { "schema": { "type": "object" } } }
                        },
                        "401": { "$ref": "#/components/responses/Unauthorized" }
                    }
                }
            },
            "/v1/operator/entities": {
                "get": {
                    "operationId": "operatorListEntities",
                    "summary": "Story 48.4 — operator entity-admin: list/search claimed brands. Filters claim_status, verification_method, and a case-insensitive domain substring (filters AND together); limit/offset pagination (default limit 50, max 200). Operator-scoped: gated by the global ANSEO_OPERATOR_API_KEY (X-Anseo-API-Key); tenant project keys are rejected with 403. Reached server-to-server by the anseo-web BFF.",
                    "parameters": [
                        { "name": "claim_status", "in": "query", "required": false, "schema": { "type": "string", "enum": ["unclaimed", "pending", "verified", "revoked", "pending_conflict"] } },
                        { "name": "verification_method", "in": "query", "required": false, "schema": { "type": "string", "enum": ["dns_txt", "email_magic_link", "manual_override"] } },
                        { "name": "domain", "in": "query", "required": false, "schema": { "type": "string" }, "description": "Case-insensitive substring of the domain." },
                        { "name": "limit", "in": "query", "required": false, "schema": { "type": "integer", "default": 50, "maximum": 200 } },
                        { "name": "offset", "in": "query", "required": false, "schema": { "type": "integer", "default": 0 } }
                    ],
                    "responses": {
                        "200": { "description": "OK — { entities: OperatorEntity[], limit, offset, count }", "content": { "application/json": { "schema": { "type": "object" } } } },
                        "401": { "$ref": "#/components/responses/Unauthorized" },
                        "403": { "description": "Forbidden — a non-operator (e.g. tenant project) key.", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Error" } } } }
                    }
                }
            },
            "/v1/operator/entities/{domain}": {
                "get": {
                    "operationId": "operatorGetEntity",
                    "summary": "Story 48.4 — operator entity-admin: one entity by domain plus its full verification_attempts history (newest-first). Operator-scoped (ANSEO_OPERATOR_API_KEY); tenant keys 403.",
                    "parameters": [
                        { "name": "domain", "in": "path", "required": true, "schema": { "type": "string" } }
                    ],
                    "responses": {
                        "200": { "description": "OK — OperatorEntity flattened with verification_attempts[]", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/OperatorEntityDetail" } } } },
                        "401": { "$ref": "#/components/responses/Unauthorized" },
                        "403": { "description": "Forbidden — non-operator key.", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Error" } } } },
                        "404": { "description": "No entity for this domain.", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Error" } } } }
                    }
                }
            },
            "/v1/operator/entities/{domain}/revoke": {
                "post": {
                    "operationId": "operatorRevokeEntity",
                    "summary": "Story 48.4 — revoke a claimed entity via the SHARED revoke path (set claim_status=revoked + start 14-day grace period + append revocation ledger row) — the same path the daily re-verify job uses, not a fork. Actor read from X-Anseo-Operator-Actor / operator body. Operator-scoped; tenant keys 403.",
                    "parameters": [
                        { "name": "domain", "in": "path", "required": true, "schema": { "type": "string" } }
                    ],
                    "requestBody": { "required": false, "content": { "application/json": { "schema": { "type": "object", "properties": { "operator": { "type": "string" } } } } } },
                    "responses": {
                        "200": { "description": "Updated OperatorEntity.", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/OperatorEntity" } } } },
                        "401": { "$ref": "#/components/responses/Unauthorized" },
                        "403": { "description": "Forbidden — non-operator key.", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Error" } } } },
                        "404": { "description": "No entity for this domain.", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Error" } } } }
                    }
                }
            },
            "/v1/operator/entities/{domain}/override-verify": {
                "post": {
                    "operationId": "operatorOverrideVerify",
                    "summary": "Story 48.4 — manually mark an entity verified with a REQUIRED recorded reason; verification_method is set to manual_override (distinct from the self-service dns_txt / email_magic_link methods). Empty reason → 400. Operator-scoped; tenant keys 403.",
                    "parameters": [
                        { "name": "domain", "in": "path", "required": true, "schema": { "type": "string" } }
                    ],
                    "requestBody": { "required": true, "content": { "application/json": { "schema": { "type": "object", "required": ["reason"], "properties": { "reason": { "type": "string" }, "operator": { "type": "string" } } } } } },
                    "responses": {
                        "200": { "description": "Updated OperatorEntity (verified, manual_override).", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/OperatorEntity" } } } },
                        "400": { "description": "Empty reason.", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Error" } } } },
                        "401": { "$ref": "#/components/responses/Unauthorized" },
                        "403": { "description": "Forbidden — non-operator key.", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Error" } } } },
                        "404": { "description": "No entity for this domain.", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Error" } } } }
                    }
                }
            },
            "/v1/operator/entities/{domain}/retrigger": {
                "post": {
                    "operationId": "operatorRetriggerVerification",
                    "summary": "Story 48.4 — re-issue the 43.2 email magic-link verification (mint a fresh challenge + re-send via the comms SMTP wire). Honest failure: if mail is not configured the call returns 502 (no silent success). Operator-scoped; tenant keys 403.",
                    "parameters": [
                        { "name": "domain", "in": "path", "required": true, "schema": { "type": "string" } }
                    ],
                    "requestBody": { "required": true, "content": { "application/json": { "schema": { "type": "object", "required": ["email"], "properties": { "email": { "type": "string" }, "operator": { "type": "string" } } } } } },
                    "responses": {
                        "200": { "description": "{ domain, state, method, email_sent_to }", "content": { "application/json": { "schema": { "type": "object" } } } },
                        "401": { "$ref": "#/components/responses/Unauthorized" },
                        "403": { "description": "Forbidden — non-operator key.", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Error" } } } },
                        "404": { "description": "No entity for this domain.", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Error" } } } },
                        "502": { "description": "Challenge created but the magic-link email could not be sent (SMTP not configured / dispatch failed).", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Error" } } } }
                    }
                }
            },
            "/v1/operator/entities/{domain}/erase": {
                "post": {
                    "operationId": "operatorEraseEntity",
                    "summary": "Story 48.4 — GDPR erase (two-step, irreversible). A call with no confirm_token returns a short-lived (~5 min) signed HMAC confirm token bound to (domain, actor) and erases NOTHING; a call presenting the matching token transactionally deletes the entity + its verification_attempts + identifiable dispute rows. KEK SAFETY: ProjectKek::destroy (crypto-shred) runs ONLY when the domain maps to EXACTLY ONE project via the identified-contribution linkage; otherwise the response carries kek_destroyed:false with a kek_skip_reason (we never destroy a KEK that could shred unrelated contributors). Operator-scoped; tenant keys 403.",
                    "parameters": [
                        { "name": "domain", "in": "path", "required": true, "schema": { "type": "string" } }
                    ],
                    "requestBody": { "required": false, "content": { "application/json": { "schema": { "type": "object", "properties": { "confirm_token": { "type": "string" }, "operator": { "type": "string" } } } } } },
                    "responses": {
                        "200": { "description": "Either an EraseChallenge (token-less call: { confirm_required, confirm_token, expires_in_secs }) or an EraseResult (confirmed: { erased, entity_rows, attempt_rows, dispute_rows, kek_destroyed, kek_skip_reason? }).", "content": { "application/json": { "schema": { "type": "object" } } } },
                        "401": { "description": "Missing operator key, or the confirm_token is invalid/expired/not bound to this (domain, operator).", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Error" } } } },
                        "403": { "description": "Forbidden — non-operator key.", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Error" } } } },
                        "404": { "description": "No entity for this domain.", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Error" } } } }
                    }
                }
            },
            "/v1/operator/consent/records": {
                "get": {
                    "operationId": "operatorConsentRecords",
                    "summary": "Story 49.0 (D1) — Plane-1 OSS operator read of the OSS-owned benchmark_consent ledger. Filters: tier (anonymous|brand_visibility), project (id), event (optin|optout), from/to (RFC3339); limit/offset pagination (default 50, max 200). Read-only. Operator-scoped (ANSEO_OPERATOR_API_KEY); tenant keys 403. benchmark-service untouched.",
                    "parameters": [
                        { "name": "tier", "in": "query", "required": false, "schema": { "type": "string", "enum": ["anonymous", "brand_visibility"] } },
                        { "name": "project", "in": "query", "required": false, "schema": { "type": "string" } },
                        { "name": "event", "in": "query", "required": false, "schema": { "type": "string", "enum": ["optin", "optout"] } },
                        { "name": "from", "in": "query", "required": false, "schema": { "type": "string", "format": "date-time" } },
                        { "name": "to", "in": "query", "required": false, "schema": { "type": "string", "format": "date-time" } },
                        { "name": "limit", "in": "query", "required": false, "schema": { "type": "integer", "default": 50, "maximum": 200 } },
                        { "name": "offset", "in": "query", "required": false, "schema": { "type": "integer", "default": 0 } }
                    ],
                    "responses": {
                        "200": { "description": "OK — { records: OperatorConsentRecord[], limit, offset, count }", "content": { "application/json": { "schema": { "type": "object" } } } },
                        "400": { "description": "Invalid tier/event/project filter.", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Error" } } } },
                        "401": { "$ref": "#/components/responses/Unauthorized" },
                        "403": { "description": "Forbidden — non-operator key.", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Error" } } } }
                    }
                }
            },
            "/v1/operator/consent/events": {
                "get": {
                    "operationId": "operatorConsentEvents",
                    "summary": "Story 49.0 (D1) — opt-in/opt-out event stream projected from the OSS-owned benchmark_consent ledger (event + terms_version + timestamp). Same filters/pagination as consent/records. Read-only. Operator-scoped; tenant keys 403.",
                    "parameters": [
                        { "name": "tier", "in": "query", "required": false, "schema": { "type": "string", "enum": ["anonymous", "brand_visibility"] } },
                        { "name": "project", "in": "query", "required": false, "schema": { "type": "string" } },
                        { "name": "event", "in": "query", "required": false, "schema": { "type": "string", "enum": ["optin", "optout"] } },
                        { "name": "from", "in": "query", "required": false, "schema": { "type": "string", "format": "date-time" } },
                        { "name": "to", "in": "query", "required": false, "schema": { "type": "string", "format": "date-time" } },
                        { "name": "limit", "in": "query", "required": false, "schema": { "type": "integer", "default": 50, "maximum": 200 } },
                        { "name": "offset", "in": "query", "required": false, "schema": { "type": "integer", "default": 0 } }
                    ],
                    "responses": {
                        "200": { "description": "OK — { events: OperatorConsentEvent[], limit, offset, count }", "content": { "application/json": { "schema": { "type": "object" } } } },
                        "400": { "description": "Invalid filter.", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Error" } } } },
                        "401": { "$ref": "#/components/responses/Unauthorized" },
                        "403": { "description": "Forbidden — non-operator key.", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Error" } } } }
                    }
                }
            },
            "/v1/operator/consent/kek-status": {
                "get": {
                    "operationId": "operatorConsentKekStatus",
                    "summary": "Story 49.0 (D1) — per-project crypto-shred/KEK status (active|shredded|pending) derived from non-secret signals only (KEK presence in the secret store + OSS-owned identified-contribution count). NEVER returns key material. Read-only. Operator-scoped; tenant keys 403.",
                    "responses": {
                        "200": { "description": "OK — { projects: { project_id, status }[], count }", "content": { "application/json": { "schema": { "type": "object" } } } },
                        "401": { "$ref": "#/components/responses/Unauthorized" },
                        "403": { "description": "Forbidden — non-operator key.", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Error" } } } }
                    }
                }
            },
            "/v1/operator/contributions/density": {
                "get": {
                    "operationId": "operatorContributionsDensity",
                    "summary": "Story 49.0 (D1) — contribution density per (provider × category × window) feeding the k>=N floor. The density_floor comes from the OSS-owned gate config; meets_floor uses the SAME contributor_count >= floor predicate as the public-benchmark density-floor source of truth (density_check). Read-only. Operator-scoped; tenant keys 403.",
                    "parameters": [
                        { "name": "window_days", "in": "query", "required": false, "schema": { "type": "integer", "default": 30 } }
                    ],
                    "responses": {
                        "200": { "description": "OK — { density_floor, window_days, segments: { provider, category, window_days, contributor_count, meets_floor }[], count }", "content": { "application/json": { "schema": { "type": "object" } } } },
                        "401": { "$ref": "#/components/responses/Unauthorized" },
                        "403": { "description": "Forbidden — non-operator key.", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Error" } } } }
                    }
                }
            },
            "/v1/operator/verification/throughput": {
                "get": {
                    "operationId": "operatorVerificationThroughput",
                    "summary": "Story 49.0 (D1) — recent verification completions/failures over the 48.4 verification_attempts substrate (counts by terminal status over a look-back window). Read-only. Operator-scoped; tenant keys 403.",
                    "parameters": [
                        { "name": "window_hours", "in": "query", "required": false, "schema": { "type": "integer", "default": 24 } }
                    ],
                    "responses": {
                        "200": { "description": "OK — { window_hours, verified, failed, revoked, expired, pending, total }", "content": { "application/json": { "schema": { "type": "object" } } } },
                        "401": { "$ref": "#/components/responses/Unauthorized" },
                        "403": { "description": "Forbidden — non-operator key.", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Error" } } } }
                    }
                }
            },
            "/v1/operator/config/benchmark-gate": {
                "get": {
                    "operationId": "operatorGetBenchmarkGate",
                    "summary": "Story 49.0 (D2) — read the OSS-owned terms-finalize gate (terms_finalized toggle + active terms_version + density_floor). This is the source of truth: an OSS consumer (CLI optin / ingest) reads it WITHOUT reading anseo_admin (ADR-007). Operator-scoped; tenant keys 403.",
                    "responses": {
                        "200": { "description": "OK — OperatorBenchmarkGate.", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/OperatorBenchmarkGate" } } } },
                        "401": { "$ref": "#/components/responses/Unauthorized" },
                        "403": { "description": "Forbidden — non-operator key.", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Error" } } } }
                    }
                },
                "put": {
                    "operationId": "operatorPutBenchmarkGate",
                    "summary": "Story 49.0 (D2) — operator-admin write of the terms-finalize gate. The source of truth lives in OSS (crates/storage), not anseo_admin; a subsequent GET reflects the write. Operator-scoped; tenant keys 403.",
                    "requestBody": { "required": true, "content": { "application/json": { "schema": { "type": "object", "required": ["terms_finalized", "terms_version", "density_floor"], "properties": { "terms_finalized": { "type": "boolean" }, "terms_version": { "type": "string" }, "density_floor": { "type": "integer", "minimum": 1 }, "operator": { "type": "string" } } } } } },
                    "responses": {
                        "200": { "description": "OK — the persisted OperatorBenchmarkGate.", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/OperatorBenchmarkGate" } } } },
                        "400": { "description": "Empty terms_version or density_floor < 1.", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Error" } } } },
                        "401": { "$ref": "#/components/responses/Unauthorized" },
                        "403": { "description": "Forbidden — non-operator key.", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Error" } } } }
                    }
                }
            },
            "/v1/plugins/install": {
                "post": {
                    "operationId": "installPlugin",
                    "summary": "Story 41.3 — verify (checksum + Ed25519 signature) and record a plugin install from the live registry by id.",
                    "requestBody": {
                        "required": true,
                        "content": { "application/json": { "schema": { "type": "object", "required": ["id"], "properties": { "id": { "type": "string" }, "acknowledge_unsigned": { "type": "boolean" } } } } }
                    },
                    "responses": {
                        "200": {
                            "description": "Install outcome (ok + signature_status + audit_event_id, or a structured error_kind).",
                            "content": { "application/json": { "schema": { "type": "object" } } }
                        },
                        "401": { "$ref": "#/components/responses/Unauthorized" },
                        "404": {
                            "description": "Plugin id not present in the registry index.",
                            "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Error" } } }
                        }
                    }
                }
            },
            "/v1/plugins/{id}": {
                "delete": {
                    "operationId": "removePlugin",
                    "summary": "Story 41.3 — soft-remove an installed plugin (worker unloads on next restart).",
                    "parameters": [
                        { "name": "id", "in": "path", "required": true, "schema": { "type": "string" } }
                    ],
                    "responses": {
                        "204": { "description": "Removed." },
                        "401": { "$ref": "#/components/responses/Unauthorized" },
                        "404": {
                            "description": "No active install for this id.",
                            "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Error" } } }
                        }
                    }
                }
            },
            "/v1/plugins/{id}/upgrade": {
                "post": {
                    "operationId": "upgradePlugin",
                    "summary": "Story 41.3 — re-install the registry-current version of a plugin (no semver resolution; the registry declares the current version).",
                    "parameters": [
                        { "name": "id", "in": "path", "required": true, "schema": { "type": "string" } }
                    ],
                    "responses": {
                        "200": {
                            "description": "Upgrade outcome (same shape as install).",
                            "content": { "application/json": { "schema": { "type": "object" } } }
                        },
                        "401": { "$ref": "#/components/responses/Unauthorized" },
                        "404": {
                            "description": "Plugin id not present in the registry index.",
                            "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Error" } } }
                        }
                    }
                }
            },
            "/v1/runs": {
                "get": {
                    "operationId": "listRuns",
                    "summary": "List recent Prompt Runs",
                    "parameters": [
                        { "$ref": "#/components/parameters/ProjectHeader" },
                        { "name": "limit", "in": "query", "schema": { "type": "integer", "minimum": 1, "maximum": 500 } },
                        { "name": "offset", "in": "query", "schema": { "type": "integer", "minimum": 0 } }
                    ],
                    "responses": {
                        "200": {
                            "description": "OK",
                            "content": { "application/json": { "schema": { "$ref": "#/components/schemas/RunListResponse" } } }
                        },
                        "401": { "$ref": "#/components/responses/Unauthorized" }
                    }
                }
            },
            "/v1/citations/summary": {
                "get": {
                    "operationId": "citationSummary",
                    "parameters": [
                        { "$ref": "#/components/parameters/ProjectHeader" },
                        { "name": "limit", "in": "query", "schema": { "type": "integer" } }
                    ],
                    "responses": {
                        "200": {
                            "description": "OK",
                            "content": { "application/json": { "schema": { "$ref": "#/components/schemas/CitationSummaryResponse" } } }
                        },
                        "401": { "$ref": "#/components/responses/Unauthorized" }
                    }
                }
            },
            "/v1/visibility/trend": {
                "get": {
                    "operationId": "visibilityTrend",
                    "parameters": [
                        { "$ref": "#/components/parameters/ProjectHeader" },
                        { "name": "prompt", "in": "query", "required": true, "schema": { "type": "string" } },
                        { "name": "days", "in": "query", "schema": { "type": "integer" } }
                    ],
                    "responses": {
                        "200": {
                            "description": "OK",
                            "content": { "application/json": { "schema": { "$ref": "#/components/schemas/VisibilityTrendResponse" } } }
                        },
                        "401": { "$ref": "#/components/responses/Unauthorized" }
                    }
                }
            },
            "/v1/prompt-runs": {
                "post": {
                    "operationId": "createPromptRun",
                    "summary": "Dispatch a one-shot prompt run for an already-declared Prompt and Provider.",
                    "parameters": [
                        { "$ref": "#/components/parameters/ProjectHeader" }
                    ],
                    "requestBody": {
                        "required": true,
                        "content": {
                            "application/json": { "schema": { "$ref": "#/components/schemas/CreatePromptRunRequest" } }
                        }
                    },
                    "responses": {
                        "202": {
                            "description": "Accepted",
                            "content": { "application/json": { "schema": { "$ref": "#/components/schemas/CreatePromptRunResponse" } } }
                        },
                        "400": {
                            "description": "Validation error",
                            "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Error" } } }
                        },
                        "401": { "$ref": "#/components/responses/Unauthorized" },
                        "403": {
                            "description": "`frontier_model_requires_byok` (frontier model in managed mode) or `byok_requires_agency_or_enterprise`. No credits are debited.",
                            "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Error" } } }
                        },
                        "422": {
                            "description": "`unsupported_model`: the model, or web search on this provider, is not supported. No credits are debited and no run is persisted.",
                            "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Error" } } }
                        }
                    }
                }
            },
            "/v1/setup/status": {
                "get": {
                    "operationId": "setupStatus",
                    "summary": "Story 15.1 — synchronous status probe across Postgres, ClickHouse, worker, webhook target, API keys, and Docker. Always returns 200; individual sections report `state: \"unknown\"` on probe failure or timeout.",
                    "parameters": [
                        { "$ref": "#/components/parameters/ProjectHeader" }
                    ],
                    "responses": {
                        "200": {
                            "description": "OK",
                            "content": { "application/json": { "schema": { "$ref": "#/components/schemas/SetupStatus" } } }
                        },
                        "401": { "$ref": "#/components/responses/Unauthorized" }
                    }
                }
            },
            "/v1/setup/clickhouse/install": {
                "post": {
                    "operationId": "clickhouseInstall",
                    "summary": "Story 15.1 — kick off (MOCK) ClickHouse local-install state machine. Returns 202 with a ULID and an SSE stream URL. Real Docker calls land in Story 15.3.",
                    "parameters": [
                        { "$ref": "#/components/parameters/ProjectHeader" }
                    ],
                    "responses": {
                        "202": {
                            "description": "Accepted",
                            "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ClickHouseInstallAccepted" } } }
                        },
                        "401": { "$ref": "#/components/responses/Unauthorized" }
                    }
                }
            },
            "/v1/setup/clickhouse/install-stream": {
                "get": {
                    "operationId": "clickhouseInstallStream",
                    "summary": "Story 15.1 — SSE stream of install progress events keyed by `id` (the ULID returned from POST /v1/setup/clickhouse/install). Closes when state reaches `complete` or `failed`.",
                    "parameters": [
                        { "$ref": "#/components/parameters/ProjectHeader" },
                        { "name": "id", "in": "query", "required": true, "schema": { "type": "string", "description": "Install ULID." } }
                    ],
                    "responses": {
                        "200": {
                            "description": "text/event-stream — each frame is a ClickHouseInstallEvent serialised as the SSE `data:` field.",
                            "content": { "text/event-stream": { "schema": { "$ref": "#/components/schemas/ClickHouseInstallEvent" } } }
                        },
                        "400": {
                            "description": "Malformed `id` (not a ULID).",
                            "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Error" } } }
                        },
                        "401": { "$ref": "#/components/responses/Unauthorized" },
                        "404": {
                            "description": "Unknown install `id` — POST /v1/setup/clickhouse/install first.",
                            "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Error" } } }
                        }
                    }
                }
            },
            "/v1/recommendations/generate": {
                "post": {
                    "operationId": "generateRecommendations",
                    "summary": "Story 19.6 — assemble an EngineInput from the project's live prompts/runs/citations, run the in-process engine, and persist the result. Returns 202 + a status_url per the Phase 2 async-write pattern.",
                    "parameters": [
                        { "$ref": "#/components/parameters/ProjectHeader" }
                    ],
                    "responses": {
                        "202": {
                            "description": "Accepted",
                            "content": { "application/json": { "schema": { "$ref": "#/components/schemas/GenerateRecommendationsAccepted" } } }
                        },
                        "401": { "$ref": "#/components/responses/Unauthorized" },
                        "503": {
                            "description": "No anseo.yaml loaded; cannot assemble recommendation inputs.",
                            "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Error" } } }
                        }
                    }
                }
            },
            "/v1/recommendations": {
                "get": {
                    "operationId": "listRecommendations",
                    "summary": "Story 19.6 — cursor-paginated active recommendations for the project, newest first.",
                    "parameters": [
                        { "$ref": "#/components/parameters/ProjectHeader" },
                        { "name": "limit", "in": "query", "schema": { "type": "integer", "minimum": 1, "maximum": 200, "default": 50 } },
                        { "name": "cursor", "in": "query", "schema": { "type": "string", "description": "Opaque page cursor from a previous response's next_cursor." } }
                    ],
                    "responses": {
                        "200": {
                            "description": "OK",
                            "content": { "application/json": { "schema": { "$ref": "#/components/schemas/RecommendationListResponse" } } }
                        },
                        "400": {
                            "description": "Malformed cursor.",
                            "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Error" } } }
                        },
                        "401": { "$ref": "#/components/responses/Unauthorized" }
                    }
                }
            },
            "/v1/recommendations/metrics": {
                "get": {
                    "operationId": "recommendationMetrics",
                    "summary": "Story 19.5 — SM-14 adoption metric for the project (Acted∨Measured / Surfaced∨later, first-party Kinds only).",
                    "parameters": [
                        { "$ref": "#/components/parameters/ProjectHeader" }
                    ],
                    "responses": {
                        "200": {
                            "description": "OK",
                            "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Sm14MetricResponse" } } }
                        },
                        "401": { "$ref": "#/components/responses/Unauthorized" }
                    }
                }
            },
            "/v1/recommendations/{id}": {
                "get": {
                    "operationId": "getRecommendation",
                    "summary": "Story 19.6 — one recommendation + full traceability. 404 when the row is absent or owned by another project.",
                    "parameters": [
                        { "$ref": "#/components/parameters/ProjectHeader" },
                        { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "description": "Recommendation ULID." } }
                    ],
                    "responses": {
                        "200": {
                            "description": "OK",
                            "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Recommendation" } } }
                        },
                        "401": { "$ref": "#/components/responses/Unauthorized" },
                        "404": {
                            "description": "Recommendation not found.",
                            "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Error" } } }
                        }
                    }
                }
            },
            "/v1/recommendations/{id}/state": {
                "patch": {
                    "operationId": "transitionRecommendation",
                    "summary": "Story 19.6 — apply a lifecycle transition (Story 19.4 state machine). Illegal transitions return 409.",
                    "parameters": [
                        { "$ref": "#/components/parameters/ProjectHeader" },
                        { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "description": "Recommendation ULID." } }
                    ],
                    "requestBody": {
                        "required": true,
                        "content": {
                            "application/json": { "schema": { "$ref": "#/components/schemas/TransitionRecommendationRequest" } }
                        }
                    },
                    "responses": {
                        "200": {
                            "description": "OK",
                            "content": { "application/json": { "schema": { "$ref": "#/components/schemas/TransitionRecommendationResponse" } } }
                        },
                        "400": {
                            "description": "Unknown target state or malformed id.",
                            "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Error" } } }
                        },
                        "401": { "$ref": "#/components/responses/Unauthorized" },
                        "404": {
                            "description": "Recommendation not found.",
                            "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Error" } } }
                        },
                        "409": {
                            "description": "Illegal lifecycle transition.",
                            "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Error" } } }
                        }
                    }
                }
            },
            "/v1/projects/{project_id}/events": {
                "get": {
                    "operationId": "subscribeEvents",
                    "summary": "Server-Sent Events stream of ARCH-17 lifecycle events for one project.",
                    "parameters": [
                        { "$ref": "#/components/parameters/ProjectHeader" },
                        { "name": "project_id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
                    ],
                    "responses": {
                        "200": {
                            "description": "text/event-stream subscription",
                            "content": { "text/event-stream": {} }
                        },
                        "401": { "$ref": "#/components/responses/Unauthorized" },
                        "403": {
                            "description": "Cross-project subscription attempt; key authorized for a different project_id.",
                            "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Error" } } }
                        }
                    }
                }
            }
        }
    });
    add_governed_analytics(&mut spec);
    add_dashboards(&mut spec);
    add_operator_billing(&mut spec);
    spec
}

/// Story 69.1 — governed Citation Intelligence analytics. Kept apart from the
/// literal above so the macro stays within its recursion limit.
fn add_governed_analytics(spec: &mut serde_json::Value) {
    fn merge(target: &mut serde_json::Value, extra: serde_json::Value) {
        if let (Some(target), serde_json::Value::Object(extra)) = (target.as_object_mut(), extra) {
            target.extend(extra);
        }
    }
    fn response(description: &str, schema: &str) -> serde_json::Value {
        json!({
            "description": description,
            "content": { "application/json": { "schema": {
                "$ref": format!("#/components/schemas/{schema}")
            } } }
        })
    }
    let error = |description: &str| response(description, "Error");
    let unauthorized = json!({ "$ref": "#/components/responses/Unauthorized" });
    let project = json!({ "$ref": "#/components/parameters/ResolvedProjectHeader" });
    let recipe_id = json!({ "name": "recipe_id", "in": "path", "required": true, "schema": { "type": "string" } });
    let query = |name: &str, kind: &str| json!({ "name": name, "in": "query", "required": false, "schema": { "type": kind } });
    let byok_forbidden =
        error("`byok_requires_agency_or_enterprise`, a missing capability, or `brand_forbidden`.");

    merge(
        &mut spec["components"]["schemas"],
        json!({
            "AnalyticsRecipeSummary": {
                "type": "object",
                "required": ["recipe_id", "version", "title", "description", "matched_topics"],
                "properties": {
                    "recipe_id": { "type": "string" },
                    "version": { "type": "integer" },
                    "title": { "type": "string" },
                    "description": { "type": "string" },
                    "matched_topics": { "type": "array", "items": { "type": "string" } }
                }
            },
            "AnalyticsRecipeSearchResponse": {
                "type": "object",
                "required": ["catalog_version", "recipes"],
                "properties": {
                    "catalog_version": { "type": "string" },
                    "recipes": { "type": "array", "items": { "$ref": "#/components/schemas/AnalyticsRecipeSummary" } }
                }
            },
            "AnalyticsLineage": {
                "type": "object",
                "required": ["metrics", "sources", "definitions"],
                "properties": {
                    "metrics": { "type": "array", "items": { "type": "string" } },
                    "sources": { "type": "array", "items": { "type": "string" } },
                    "definitions": { "type": "array", "items": {
                        "type": "object",
                        "required": ["metric_id", "version", "definition", "grain"],
                        "properties": {
                            "metric_id": { "type": "string" },
                            "version": { "type": "integer" },
                            "definition": { "type": "string" },
                            "grain": { "type": "string" }
                        }
                    } }
                }
            },
            "AnalyticsRecipe": {
                "type": "object",
                "required": ["catalog_version", "recipe_id", "version", "title", "description", "parameter_schema", "defaults", "output_shape", "lineage", "freshness_rule"],
                "properties": {
                    "catalog_version": { "type": "string" },
                    "recipe_id": { "type": "string" },
                    "version": { "type": "integer" },
                    "title": { "type": "string" },
                    "description": { "type": "string" },
                    "parameter_schema": { "type": "object" },
                    "defaults": { "type": "object" },
                    "output_shape": { "type": "object" },
                    "lineage": { "$ref": "#/components/schemas/AnalyticsLineage" },
                    "freshness_rule": { "type": "string" },
                    "required_capability": { "type": "string", "nullable": true }
                }
            },
            "AnalyticsMetricListResponse": {
                "type": "object",
                "required": ["catalog_version", "metrics"],
                "properties": {
                    "catalog_version": { "type": "string" },
                    "metrics": { "type": "array", "items": { "type": "object" } }
                }
            },
            "AnalyticsRunRequest": {
                "type": "object",
                "additionalProperties": false,
                "properties": { "parameters": { "type": "object" } }
            },
            "AnalyticsParameterError": {
                "type": "object",
                "required": ["error", "message", "missing_parameters", "unused_parameters", "type_mismatches"],
                "properties": {
                    "error": { "type": "string", "enum": ["invalid_parameters"] },
                    "message": { "type": "string" },
                    "missing_parameters": { "type": "array", "items": { "type": "string" } },
                    "unused_parameters": { "type": "array", "items": { "type": "string" } },
                    "type_mismatches": { "type": "array", "items": {
                        "type": "object",
                        "properties": {
                            "parameter": { "type": "string" },
                            "expected": { "type": "string" },
                            "message": { "type": "string" }
                        }
                    } }
                }
            },
            "AnalyticsAxis": {
                "type": "object",
                "additionalProperties": false,
                "required": ["field", "label", "type"],
                "properties": {
                    "field": { "type": "string" },
                    "label": { "type": "string" },
                    "type": { "type": "string" }
                }
            },
            "AnalyticsSeries": {
                "type": "object",
                "additionalProperties": false,
                "required": ["id", "label", "points"],
                "properties": {
                    "id": { "type": "string" },
                    "label": { "type": "string" },
                    "points": { "type": "array", "items": { "type": "object" } }
                }
            },
            "AnalyticsKpi": {
                "type": "object",
                "additionalProperties": false,
                "required": ["metric_id", "label", "value", "unit", "delta"],
                "properties": {
                    "metric_id": { "type": "string" },
                    "label": { "type": "string" },
                    "value": { "type": "number", "nullable": true },
                    "unit": { "type": "string" },
                    "delta": { "type": "number", "nullable": true }
                }
            },
            "AnalyticsTable": {
                "type": "object",
                "additionalProperties": false,
                "required": ["columns", "rows"],
                "properties": {
                    "columns": { "type": "array", "items": { "type": "string" } },
                    "rows": { "type": "array", "items": { "type": "array", "items": {} } }
                }
            },
            "AnalyticsProvenance": {
                "type": "object",
                "additionalProperties": false,
                "required": ["sql_hashes", "row_count", "truncated", "executed_at"],
                "properties": {
                    "sql_hashes": { "type": "array", "items": { "type": "string" } },
                    "row_count": { "type": "integer", "minimum": 0 },
                    "truncated": { "type": "boolean" },
                    "executed_at": { "type": "string", "format": "date-time" }
                }
            },
            "WidgetSpec": {
                "type": "object",
                "required": ["widget_spec_version", "recipe_id", "recipe_version", "catalog_version", "title", "chart_type", "axes", "series", "kpi_summary", "table", "lineage", "freshness", "parameters", "provenance", "status"],
                "properties": {
                    "widget_spec_version": { "type": "integer", "enum": [1] },
                    "recipe_id": { "type": "string" },
                    "recipe_version": { "type": "integer" },
                    "catalog_version": { "type": "string" },
                    "title": { "type": "string" },
                    "chart_type": { "type": "string", "enum": ["bar", "line", "area", "kpi", "table", "scatter", "list"] },
                    "axes": {
                        "type": "object",
                        "additionalProperties": false,
                        "required": ["x", "y"],
                        "properties": {
                            "x": { "$ref": "#/components/schemas/AnalyticsAxis" },
                            "y": { "$ref": "#/components/schemas/AnalyticsAxis" }
                        }
                    },
                    "series": { "type": "array", "items": { "$ref": "#/components/schemas/AnalyticsSeries" } },
                    "kpi_summary": { "type": "array", "items": { "$ref": "#/components/schemas/AnalyticsKpi" } },
                    "table": { "$ref": "#/components/schemas/AnalyticsTable" },
                    "lineage": { "$ref": "#/components/schemas/AnalyticsLineage" },
                    "freshness": {
                        "type": "object",
                        "required": ["as_of", "rule"],
                        "properties": {
                            "as_of": { "type": "string", "format": "date-time", "nullable": true },
                            "rule": { "type": "string" }
                        }
                    },
                    "parameters": { "type": "object" },
                    "provenance": { "$ref": "#/components/schemas/AnalyticsProvenance" },
                    "status": { "type": "string", "enum": ["ok", "empty", "source_unavailable"] },
                    "message": { "type": "string" }
                }
            },
            "AnalyticsAskRequest": {
                "type": "object",
                "additionalProperties": false,
                "required": ["question"],
                "properties": { "question": { "type": "string", "minLength": 1, "maxLength": 2000 } }
            },
            "AnalyticsAskResponse": {
                "type": "object",
                "required": ["status", "answer", "widget", "lineage", "credits_charged", "fair_use", "suggested_recipes"],
                "properties": {
                    "status": { "type": "string", "enum": ["ok", "no_match"] },
                    "answer": { "type": "string" },
                    "widget": {
                        "nullable": true,
                        "oneOf": [
                            { "$ref": "#/components/schemas/WidgetSpec" },
                            { "nullable": true, "enum": [null] }
                        ],
                        "description": "Null when no recipe matched."
                    },
                    "lineage": {
                        "nullable": true,
                        "oneOf": [
                            { "$ref": "#/components/schemas/AnalyticsLineage" },
                            { "nullable": true, "enum": [null] }
                        ],
                        "description": "Null when no recipe matched."
                    },
                    "credits_charged": { "type": "integer", "enum": [0] },
                    "fair_use": {
                        "type": "object",
                        "properties": {
                            "limit": { "type": "integer" },
                            "remaining": { "type": "integer" },
                            "reset_at": { "type": "string", "format": "date-time" },
                            "daily_limit": { "type": "integer" },
                            "daily_remaining": { "type": "integer" },
                            "daily_reset_at": { "type": "string", "format": "date-time" }
                        }
                    },
                    "suggested_recipes": { "type": "array", "items": { "type": "object" } }
                }
            },
            "AnalyticsFairUseError": {
                "type": "object",
                "required": ["error", "message", "retry_after_seconds", "credits_charged"],
                "properties": {
                    "error": { "type": "string", "enum": ["analytics_fair_use_limit_exceeded"] },
                    "message": { "type": "string" },
                    "retry_after_seconds": { "type": "integer" },
                    "credits_charged": { "type": "integer", "enum": [0] }
                }
            },
            "AnalyticsByokRequest": {
                "type": "object",
                "additionalProperties": false,
                "required": ["base_url", "api_key", "model"],
                "properties": {
                    "base_url": { "type": "string", "description": "Public https URL ending in /v1." },
                    "api_key": { "type": "string", "format": "password", "writeOnly": true },
                    "model": { "type": "string" }
                }
            },
            "AnalyticsByokConfig": {
                "type": "object",
                "required": ["configured"],
                "properties": {
                    "configured": { "type": "boolean" },
                    "base_url": { "type": "string" },
                    "model": { "type": "string" },
                    "key_hint": { "type": "string", "nullable": true },
                    "use_managed_default": { "type": "boolean" },
                    "updated_at": { "type": "string", "format": "date-time" }
                }
            }
        }),
    );

    merge(
        &mut spec["paths"],
        json!({
            "/v1/analytics/recipes": { "get": {
                "operationId": "searchAnalyticsRecipes",
                "summary": "Search governed Citation Intelligence recipes.",
                "parameters": [project, query("query", "string"), query("topic", "string"), query("limit", "integer")],
                "responses": { "200": response("Ranked recipes.", "AnalyticsRecipeSearchResponse"), "401": unauthorized }
            } },
            "/v1/analytics/recipes/{recipe_id}": { "get": {
                "operationId": "getAnalyticsRecipe",
                "summary": "One governed recipe with parameter schema and lineage.",
                "parameters": [project, recipe_id],
                "responses": { "200": response("Recipe.", "AnalyticsRecipe"), "401": unauthorized, "404": error("Unknown recipe, or project_not_found: unknown or ambiguous X-Anseo-Project, or no header and not exactly one active project.") }
            } },
            "/v1/analytics/recipes/{recipe_id}/run": { "post": {
                "operationId": "runAnalyticsRecipe",
                "summary": "Run a governed recipe. No LLM call, no Run Credits.",
                "parameters": [project, recipe_id],
                "requestBody": { "required": true, "content": { "application/json": { "schema": { "$ref": "#/components/schemas/AnalyticsRunRequest" } } } },
                "responses": {
                    "200": response("Pin-ready widget.", "WidgetSpec"),
                    "400": response("Preflight validation failed; no query ran.", "AnalyticsParameterError"),
                    "401": unauthorized,
                    "404": error("Unknown recipe, brand or domain, or project_not_found: unknown or ambiguous X-Anseo-Project, or no header and not exactly one active project."),
                    "503": error("Recipe time limit exceeded, or service_unavailable when a capability, brand or caller check could not be completed.")
                }
            } },
            "/v1/analytics/metrics": { "get": {
                "operationId": "listAnalyticsMetrics",
                "summary": "Governed metric definitions.",
                "parameters": [project, query("query", "string")],
                "responses": { "200": response("Metrics.", "AnalyticsMetricListResponse"), "401": unauthorized }
            } },
            "/v1/analytics/ask": { "post": {
                "operationId": "askAnalytics",
                "summary": "Ask the Citation Intelligence Analytics Agent. Zero Run Credits; no free-form SQL.",
                "parameters": [project],
                "requestBody": { "required": true, "content": { "application/json": { "schema": { "$ref": "#/components/schemas/AnalyticsAskRequest" } } } },
                "responses": {
                    "200": response("Answer.", "AnalyticsAskResponse"),
                    "400": error("Invalid question."),
                    "401": unauthorized,
                    "403": error("`byok_requires_agency_or_enterprise`, missing `org:read`, or a recipe this operator is not permitted to read."),
                    "429": response("Per-organization fair-use cap; see Retry-After.", "AnalyticsFairUseError"),
                    "502": error("`analytics_llm_error`: unusable model response."),
                    "503": error("`analytics_llm_unavailable`, `recipe_unavailable`, fair-use state unavailable, or service_unavailable when a capability, plan, or caller-resolution check could not be completed.")
                }
            } },
            "/v1/analytics/byok": {
                "get": {
                    "operationId": "getAnalyticsByok",
                    "summary": "BYOK endpoint metadata (Agency and Enterprise). Never returns the key.",
                    "parameters": [project],
                    "responses": { "200": response("Configuration.", "AnalyticsByokConfig"), "401": unauthorized, "403": byok_forbidden }
                },
                "post": {
                    "operationId": "putAnalyticsByok",
                    "summary": "Create or rotate the BYOK endpoint (Agency and Enterprise).",
                    "parameters": [project],
                    "requestBody": { "required": true, "content": { "application/json": { "schema": { "$ref": "#/components/schemas/AnalyticsByokRequest" } } } },
                    "responses": { "200": response("Configuration.", "AnalyticsByokConfig"), "400": error("Invalid endpoint, model or key."), "401": unauthorized, "403": byok_forbidden, "503": error("Key vault unavailable, or service_unavailable when a capability, plan, caller-resolution, or brand access check could not be completed.") }
                },
                "delete": {
                    "operationId": "deleteAnalyticsByok",
                    "summary": "Delete the BYOK endpoint and key (Agency and Enterprise).",
                    "parameters": [project],
                    "responses": { "204": { "description": "Deleted." }, "401": unauthorized, "403": byok_forbidden, "404": error("Not configured, or project_not_found: unknown or ambiguous X-Anseo-Project, or no header and not exactly one active project.") }
                }
            },
            "/v1/analytics/byok/use-managed-default": { "post": {
                "operationId": "useManagedAnalyticsDefault",
                "summary": "Route future questions to the managed default without reading the stored key.",
                "parameters": [project],
                "responses": {
                    "200": { "description": "Switched.", "content": { "application/json": { "schema": { "type": "object", "properties": { "use_managed_default": { "type": "boolean" } } } } } },
                    "401": unauthorized,
                    "403": error("Requires an Owner or Admin, `byok_requires_agency_or_enterprise`, or `brand_forbidden`."),
                    "404": error("Not configured, or project_not_found: unknown or ambiguous X-Anseo-Project, or no header and not exactly one active project.")
                }
            } }
        }),
    );
    let error_response = |description: &str| {
        json!({
            "description": description,
            "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Error" } } }
        })
    };
    let add = |spec: &mut serde_json::Value,
               path: &str,
               method: &str,
               status: &str,
               description: &str| {
        spec["paths"][path][method]["responses"][status] = error_response(description);
    };
    for (path, method) in [
        ("/v1/analytics/recipes", "get"),
        ("/v1/analytics/metrics", "get"),
    ] {
        add(spec, path, method, "400", "Invalid query parameter.");
    }
    for (path, method) in [
        ("/v1/analytics/recipes", "get"),
        ("/v1/analytics/metrics", "get"),
    ] {
        add(spec, path, method, "403", "Missing capability.");
    }
    add(
        spec,
        "/v1/analytics/recipes/{recipe_id}",
        "get",
        "403",
        "Missing capability.",
    );
    add(
        spec,
        "/v1/analytics/recipes/{recipe_id}/run",
        "post",
        "403",
        "Missing capability, or the recipe or brand is not permitted.",
    );
    add(
        spec,
        "/v1/analytics/byok/use-managed-default",
        "post",
        "503",
        "service_unavailable: a capability, caller-resolution, or brand access check could not be completed.",
    );
    for (path, method) in [
        ("/v1/analytics/byok", "get"),
        ("/v1/analytics/byok", "delete"),
    ] {
        add(
            spec,
            path,
            method,
            "503",
            "service_unavailable: a capability, plan, caller-resolution, or brand access check could not be completed.",
        );
    }
    for (path, method) in [
        ("/v1/analytics/recipes", "get"),
        ("/v1/analytics/recipes/{recipe_id}", "get"),
        ("/v1/analytics/metrics", "get"),
    ] {
        add(
            spec,
            path,
            method,
            "503",
            "service_unavailable: a capability or caller-resolution check could not be completed.",
        );
    }
    for (path, method) in [
        ("/v1/analytics/recipes", "get"),
        ("/v1/analytics/recipes/{recipe_id}", "get"),
        ("/v1/analytics/recipes/{recipe_id}/run", "post"),
        ("/v1/analytics/metrics", "get"),
        ("/v1/analytics/ask", "post"),
        ("/v1/analytics/byok", "get"),
        ("/v1/analytics/byok", "post"),
        ("/v1/analytics/byok", "delete"),
        ("/v1/analytics/byok/use-managed-default", "post"),
    ] {
        add(
            spec,
            path,
            method,
            "500",
            "internal_error: the request could not be completed.",
        );
    }
    for (path, method) in [
        ("/v1/analytics/recipes", "get"),
        ("/v1/analytics/metrics", "get"),
        ("/v1/analytics/ask", "post"),
        ("/v1/analytics/byok", "get"),
        ("/v1/analytics/byok", "post"),
    ] {
        add(
            spec,
            path,
            method,
            "404",
            "project_not_found: unknown or ambiguous X-Anseo-Project, or no header and not exactly one active project.",
        );
    }
    add(
        spec,
        "/v1/analytics/recipes/{recipe_id}",
        "get",
        "400",
        "Invalid path parameter.",
    );

    document_api_alias(spec);
}

/// Story 69.2 — Citation Intelligence custom dashboards. Every path except the
/// public share view is authenticated, and all are also mounted under `/api/v1`.
fn add_dashboards(spec: &mut serde_json::Value) {
    use serde_json::Value;

    fn reference(schema: &str) -> Value {
        json!({ "$ref": format!("#/components/schemas/{schema}") })
    }
    fn content(schema: Value) -> Value {
        json!({ "application/json": { "schema": schema } })
    }
    fn request(required: Value, properties: Value) -> Value {
        if required.as_array().is_some_and(|a| a.is_empty()) {
            json!({ "type": "object", "additionalProperties": false, "properties": properties })
        } else {
            json!({ "type": "object", "additionalProperties": false, "required": required, "properties": properties })
        }
    }
    fn shape(properties: Value) -> Value {
        let required: Vec<String> = properties
            .as_object()
            .map(|p| p.keys().cloned().collect())
            .unwrap_or_default();
        json!({ "type": "object", "required": required, "properties": properties })
    }
    fn array(items: Value) -> Value {
        json!({ "type": "array", "items": items })
    }

    let string = json!({ "type": "string" });
    let uuid = json!({ "type": "string", "format": "uuid" });
    let time = json!({ "type": "string", "format": "date-time" });
    let nullable_uuid = json!({ "type": "string", "format": "uuid", "nullable": true });
    let nullable_time = json!({ "type": "string", "format": "date-time", "nullable": true });
    let object = json!({ "type": "object" });
    let integer = json!({ "type": "integer" });
    let widget_type = json!({ "type": "string", "enum": ["kpi", "time_series", "provider_bar", "citation_matrix", "readiness_scatter", "claim_gap_list"] });
    let x = json!({ "type": "integer", "minimum": 0, "maximum": 11 });
    let y = json!({ "type": "integer", "minimum": 0, "maximum": 10000 });
    let w = json!({ "type": "integer", "minimum": 1, "maximum": 12, "description": "x + w must not exceed 12." });
    let h = json!({ "type": "integer", "minimum": 1, "maximum": 24 });
    let name = json!({ "type": "string", "minLength": 1, "maxLength": 120 });
    let description = json!({ "type": "string", "maxLength": 1000, "nullable": true });
    let title = json!({ "type": "string", "maxLength": 120, "nullable": true });

    let summary = json!({
        "id": uuid, "name": string, "description": description,
        "template_id": { "type": "string", "nullable": true },
        "global_filters": reference("DashboardGlobalFilters"), "is_pinned": { "type": "boolean" },
        "pinned_at": nullable_time, "created_by": nullable_uuid, "updated_by": nullable_uuid,
        "created_at": time, "updated_at": time
    });
    let with = |extra_name: &str, extra: Value| {
        let mut properties = summary.clone();
        properties[extra_name] = extra;
        shape(properties)
    };
    let dashboard = {
        let mut properties = summary.clone();
        properties["widgets"] = array(reference("DashboardWidget"));
        properties["permissions"] = reference("DashboardItemPermissions");
        shape(properties)
    };
    let rendered = |with_id: bool| {
        let mut properties = json!({
            "widget_type": widget_type, "title": title, "x": x, "y": y, "w": w, "h": h, "options": object,
            "widget": { "nullable": true, "oneOf": [reference("WidgetSpec"), json!({"nullable": true, "enum": [null]})] }
        });
        if with_id {
            properties["widget_id"] = uuid.clone();
        }
        let mut schema = shape(properties);
        schema["properties"]["error"] = json!({
            "type": "object",
            "description": "Present when `widget` is null.",
            "required": ["code"],
            "properties": { "code": { "type": "string", "enum": ["billing_forbidden", "brand_forbidden", "brand_not_found", "domain_not_found", "invalid_parameters", "recipe_timeout", "recipe_failed"] } }
        });
        schema
    };
    let compare_values = json!(["previous_period", "none"]);
    let compare = shape(json!({
        "requested": { "type": "string", "enum": compare_values },
        "applied": { "type": "string", "enum": compare_values }
    }));
    let share_link = json!({
        "id": uuid, "expires_at": time, "revoked_at": nullable_time,
        "created_by": nullable_uuid, "created_at": time, "active": { "type": "boolean" }
    });
    let mut created_link = share_link.clone();
    created_link["token"] = json!({ "type": "string", "description": "Returned only here." });
    created_link["url"] = string.clone();

    let schemas = json!({
        "DashboardGlobalFilters": {
            "type": "object", "additionalProperties": false,
            "properties": {
                "window_days": { "type": "integer", "minimum": 1, "maximum": 366 },
                "end_date": { "type": "string", "format": "date" },
                "providers": array(string.clone()),
                "domain": string,
                "compare": { "type": "string", "enum": compare_values, "description": "Compare with the previous period (the default), or `none` to remove the comparison." }
            }
        },
        "DashboardWidget": shape(json!({
            "id": uuid, "recipe_id": string, "recipe_version": integer, "params": object,
            "widget_type": widget_type, "title": title, "x": x, "y": y, "w": w, "h": h,
            "options": object, "created_at": time, "updated_at": time
        })),
        "DashboardPermissions": ({
            let mut permissions = shape(json!({
            "can_write": { "type": "boolean", "description": "The caller may create and change dashboards." },
            "can_view_billing": { "type": "boolean", "description": "The caller may see billing analytics. Per-widget `billing_forbidden` withholding stays authoritative." },
            "can_share": { "type": "boolean", "description": "Present on a dashboard: the caller may create a share link for it." },
            "can_duplicate": { "type": "boolean", "description": "Present on a dashboard: the caller may duplicate it." }
        }));
            // The top-level list permissions describe the caller only.
            permissions["required"] = json!(["can_view_billing", "can_write"]);
            permissions
        }),
        "DashboardItemPermissions": shape(json!({
            "can_write": { "type": "boolean", "description": "The caller may create and change dashboards." },
            "can_view_billing": { "type": "boolean", "description": "The caller may see billing analytics. Per-widget `billing_forbidden` withholding stays authoritative." },
            "can_share": { "type": "boolean", "description": "Present on a dashboard: the caller may create a share link for it." },
            "can_duplicate": { "type": "boolean", "description": "Present on a dashboard: the caller may duplicate it." },
            "permissions_unavailable": { "type": "boolean", "description": "A permission check could not be completed, so a `false` above may not be a denial. Retry later." }
        })),
        "Dashboard": dashboard,
        "DashboardSummary": ({
            let mut item = with("widget_count", integer.clone());
            item["properties"]["permissions"] = reference("DashboardItemPermissions");
            let required = item["required"].as_array_mut().expect("summary required fields");
            required.push(json!("permissions"));
            required.sort_by(|a, b| a.as_str().cmp(&b.as_str()));
            item
        }),
        "DashboardList": shape(json!({
            "dashboards": array(reference("DashboardSummary")),
            "permissions": reference("DashboardPermissions")
        })),
        "DashboardCreateRequest": request(json!([]), json!({
            "name": name, "description": description,
            "template_id": { "type": "string", "enum": ["executive_overview", "multi_llm_sov", "technical_readiness_apex_parity", "agency_client_report"] },
            "global_filters": reference("DashboardGlobalFilters")
        })),
        "DashboardUpdateRequest": request(json!([]), json!({
            "name": name, "description": description, "global_filters": reference("DashboardGlobalFilters")
        })),
        "DashboardWidgetCreateRequest": request(json!(["recipe_id", "widget_type"]), json!({
            "recipe_id": string, "recipe_version": integer, "params": object, "widget_type": widget_type,
            "title": title, "x": x, "y": y, "w": w, "h": h, "options": object
        })),
        "DashboardWidgetUpdateRequest": request(json!([]), json!({
            "params": object, "widget_type": widget_type, "title": title,
            "x": x, "y": y, "w": w, "h": h, "options": object
        })),
        "DashboardLayout": array(request(json!(["widget_id", "x", "y", "w", "h"]), json!({
            "widget_id": uuid, "x": x, "y": y, "w": w, "h": h
        }))),
        "DashboardData": shape(json!({
            "dashboard_id": uuid, "global_filters": reference("DashboardGlobalFilters"),
            "compare": compare, "widgets": array(rendered(true))
        })),
        "SharedDashboard": shape(json!({
            "name": string, "description": description,
            "global_filters": reference("DashboardGlobalFilters"),
            "compare": compare, "widgets": array(rendered(false))
        })),
        "DashboardTemplateList": shape(json!({ "templates": array(shape(json!({
            "template_id": string, "version": integer, "name": string, "description": string,
            "widgets": array(shape(json!({
                "recipe_id": string, "recipe_version": integer, "widget_type": widget_type,
                "title": string, "params": object, "x": x, "y": y, "w": w, "h": h
            })))
        }))) })),
        "DashboardShareLinkRequest": request(json!([]), json!({
            "expires_in_days": { "type": "integer", "minimum": 1, "maximum": 30, "default": 7 }
        })),
        "DashboardShareLink": shape(share_link),
        "DashboardShareLinkCreated": shape(created_link),
        "DashboardShareLinkList": shape(json!({ "share_links": array(reference("DashboardShareLink")) }))
    });
    if let (Some(target), Value::Object(extra)) =
        (spec["components"]["schemas"].as_object_mut(), schemas)
    {
        target.extend(extra);
    }

    // (path, method, operationId, summary, request schema, success status, response schema)
    type Operation = (
        &'static str,
        &'static str,
        &'static str,
        &'static str,
        &'static str,
        &'static str,
        &'static str,
    );
    const OPERATIONS: [Operation; 17] = [
        (
            "/v1/dashboards",
            "get",
            "listDashboards",
            "List dashboards, pinned first.",
            "",
            "200",
            "DashboardList",
        ),
        (
            "/v1/dashboards",
            "post",
            "createDashboard",
            "Create an empty dashboard or one from a starter template.",
            "DashboardCreateRequest",
            "201",
            "Dashboard",
        ),
        (
            "/v1/dashboards/{id}",
            "get",
            "getDashboard",
            "A dashboard with its widgets and filter preset.",
            "",
            "200",
            "Dashboard",
        ),
        (
            "/v1/dashboards/{id}",
            "patch",
            "updateDashboard",
            "Rename, describe or change the filter preset.",
            "DashboardUpdateRequest",
            "200",
            "Dashboard",
        ),
        (
            "/v1/dashboards/{id}",
            "delete",
            "deleteDashboard",
            "Soft delete.",
            "",
            "204",
            "",
        ),
        (
            "/v1/dashboards/{id}/duplicate",
            "post",
            "duplicateDashboard",
            "Deep copy a dashboard and its widgets.",
            "",
            "201",
            "Dashboard",
        ),
        (
            "/v1/dashboards/{id}/pin",
            "post",
            "pinDashboard",
            "Pin a dashboard.",
            "",
            "200",
            "Dashboard",
        ),
        (
            "/v1/dashboards/{id}/unpin",
            "post",
            "unpinDashboard",
            "Unpin a dashboard.",
            "",
            "200",
            "Dashboard",
        ),
        (
            "/v1/dashboards/{id}/widgets",
            "post",
            "addDashboardWidget",
            "Bind a governed recipe as a widget.",
            "DashboardWidgetCreateRequest",
            "201",
            "DashboardWidget",
        ),
        (
            "/v1/dashboards/{id}/widgets/{widget_id}",
            "patch",
            "updateDashboardWidget",
            "Change a widget's title, widget_type, parameters, options or position.",
            "DashboardWidgetUpdateRequest",
            "200",
            "DashboardWidget",
        ),
        (
            "/v1/dashboards/{id}/widgets/{widget_id}",
            "delete",
            "deleteDashboardWidget",
            "Remove a widget.",
            "",
            "204",
            "",
        ),
        (
            "/v1/dashboards/{id}/layout",
            "put",
            "setDashboardLayout",
            "Atomically move widgets.",
            "DashboardLayout",
            "200",
            "Dashboard",
        ),
        (
            "/v1/dashboards/{id}/data",
            "get",
            "getDashboardData",
            "Run every widget through the guarded recipe executor.",
            "",
            "200",
            "DashboardData",
        ),
        (
            "/v1/dashboard-templates",
            "get",
            "listDashboardTemplates",
            "The four starter templates.",
            "",
            "200",
            "DashboardTemplateList",
        ),
        (
            "/v1/dashboards/{id}/share-links",
            "post",
            "createDashboardShareLink",
            "Create a read-only expiring link. The token is returned once.",
            "DashboardShareLinkRequest",
            "201",
            "DashboardShareLinkCreated",
        ),
        (
            "/v1/dashboards/{id}/share-links",
            "get",
            "listDashboardShareLinks",
            "Share link metadata. Never tokens or hashes.",
            "",
            "200",
            "DashboardShareLinkList",
        ),
        (
            "/v1/dashboards/{id}/share-links/{link_id}",
            "delete",
            "revokeDashboardShareLink",
            "Revoke a share link.",
            "",
            "204",
            "",
        ),
    ];

    for (path, method, operation_id, summary, body, status, response) in OPERATIONS {
        let mut parameters =
            vec![json!({ "$ref": "#/components/parameters/ResolvedProjectHeader" })];
        for name in ["id", "widget_id", "link_id"] {
            if path.contains(&format!("{{{name}}}")) {
                parameters
                    .push(json!({ "name": name, "in": "path", "required": true, "schema": uuid }));
            }
        }
        if operation_id == "getDashboardData" {
            let filters = json!([
                {
                    "name": "window_days",
                    "in": "query",
                    "required": false,
                    "description": "Session-only override of the saved window. Not stored. When any session override is present, omitted filter keys are cleared for that read rather than kept from the saved filters.",
                    "schema": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 366
                    }
                },
                {
                    "name": "end_date",
                    "in": "query",
                    "required": false,
                    "description": "Session-only override of the saved end date. Not stored. When any session override is present, omitted filter keys are cleared for that read rather than kept from the saved filters.",
                    "schema": {
                        "type": "string",
                        "format": "date"
                    }
                },
                {
                    "name": "providers",
                    "in": "query",
                    "required": false,
                    "description": "Session-only comma-separated provider override. Not stored. When any session override is present, omitted filter keys are cleared for that read rather than kept from the saved filters.",
                    "schema": {
                        "type": "string"
                    }
                },
                {
                    "name": "domain",
                    "in": "query",
                    "required": false,
                    "description": "Session-only domain override. Not stored. When any session override is present, omitted filter keys are cleared for that read rather than kept from the saved filters.",
                    "schema": {
                        "type": "string"
                    }
                },
                {
                    "name": "compare",
                    "in": "query",
                    "required": false,
                    "description": "Session-only comparison override. Not stored. When any session override is present, omitted filter keys are cleared for that read rather than kept from the saved filters.",
                    "schema": {
                        "type": "string",
                        "enum": compare_values
                    }
                },
                {
                    "name": "override",
                    "in": "query",
                    "required": false,
                    "description": "Set to true to apply only the filter query keys in this request, including an empty set. Omitted filter keys are cleared for this read. With override=false and no filter keys, or with no query, the saved filters are used. A non-empty set of filter keys also replaces the saved set for this read, unless override=false, which is rejected. Nothing is stored.",
                    "schema": {
                        "type": "boolean"
                    }
                }
            ]);
            parameters.extend(
                filters
                    .as_array()
                    .expect("filter parameters")
                    .iter()
                    .cloned(),
            );
        }
        let mut success = json!({ "description": "Success." });
        if !response.is_empty() {
            success["content"] = content(reference(response));
        }
        let error = |description: &str| json!({ "description": description, "content": content(reference("Error")) });
        let mut operation = json!({
            "operationId": operation_id,
            "summary": summary,
            "description": format!("Also served at `/api{path}` with identical authentication and schemas."),
            "parameters": parameters,
            "responses": {
                "400": error("Invalid input, unknown recipe or template, or a SQL field."),
                "401": { "$ref": "#/components/responses/Unauthorized" },
                "403": error("Missing capability."),
                "404": error("dashboard_not_found, widget not found, brand_not_found, domain_not_found, or project_not_found (unknown or ambiguous X-Anseo-Project, or no header and not exactly one active project)."),
                "422": error("Dashboard or widget limit reached.")
            }
        });
        operation["responses"][status] = success;
        if !body.is_empty() {
            operation["requestBody"] = json!({
                "required": body != "DashboardShareLinkRequest",
                "content": content(reference(body))
            });
        }
        spec["paths"][path][method] = operation;
    }

    for (path, item) in spec["paths"].as_object_mut().into_iter().flatten() {
        if !path.starts_with("/v1/dashboard") {
            continue;
        }
        for (method, operation) in item.as_object_mut().into_iter().flatten() {
            let Some(operation_id) = operation.get("operationId").and_then(|v| v.as_str()) else {
                continue;
            };
            let keeps_422 = matches!(
                operation_id,
                "createDashboard" | "duplicateDashboard" | "addDashboardWidget"
            );
            let drops_400 = matches!(operation_id, "listDashboards" | "listDashboardTemplates");
            if let Some(responses) = operation
                .get_mut("responses")
                .and_then(|r| r.as_object_mut())
            {
                if !keeps_422 {
                    responses.remove("422");
                }
                if drops_400 {
                    responses.remove("400");
                }
            }
            let _ = method;
        }
    }

    for (path, method) in [
        ("/v1/dashboards", "post"),
        ("/v1/dashboards/{id}", "patch"),
        ("/v1/dashboards/{id}/widgets", "post"),
        ("/v1/dashboards/{id}/widgets/{widget_id}", "patch"),
        ("/v1/dashboards/{id}/layout", "put"),
        ("/v1/dashboards/{id}/share-links", "post"),
    ] {
        spec["paths"][path][method]["responses"]["413"] = json!({
            "description": "payload_too_large: the request body exceeds the size limit.",
            "content": content(reference("Error"))
        });
    }

    for operation_id in ["listDashboards", "listDashboardTemplates"] {
        for item in spec["paths"]
            .as_object_mut()
            .into_iter()
            .flatten()
            .map(|(_, item)| item)
        {
            for operation in item.as_object_mut().into_iter().flatten().map(|(_, op)| op) {
                if operation.get("operationId").and_then(|v| v.as_str()) == Some(operation_id) {
                    operation["responses"]["404"]["description"] =
                        json!("project_not_found: unknown or ambiguous X-Anseo-Project, or no header and not exactly one active project.");
                }
            }
        }
    }
    for operation_id in [
        "getDashboard",
        "deleteDashboard",
        "duplicateDashboard",
        "pinDashboard",
        "unpinDashboard",
        "listDashboardShareLinks",
        "revokeDashboardShareLink",
        "deleteDashboardWidget",
    ] {
        for item in spec["paths"]
            .as_object_mut()
            .into_iter()
            .flatten()
            .map(|(_, item)| item)
        {
            for operation in item.as_object_mut().into_iter().flatten().map(|(_, op)| op) {
                if operation.get("operationId").and_then(|v| v.as_str()) == Some(operation_id) {
                    if let Some(bad) = operation["responses"].get_mut("400") {
                        bad["description"] = json!("Invalid path parameter.");
                    }
                }
            }
        }
    }

    spec["paths"]["/v1/dashboards/{id}/share-links"]["post"]["responses"]["403"]["description"] = json!("Missing capability, or brand_forbidden when a widget brand is not visible to this operator.");
    spec["paths"]["/v1/dashboards/{id}/share-links"]["post"]["responses"]["409"] = json!({
        "description": "share_conflict: the dashboard changed while the share link was being created; retry.",
        "content": content(reference("Error"))
    });

    for (path, item) in spec["paths"].as_object_mut().into_iter().flatten() {
        if !path.starts_with("/v1/dashboard") {
            continue;
        }
        for operation in item
            .as_object_mut()
            .into_iter()
            .flat_map(|o| o.values_mut())
        {
            if let Some(responses) = operation
                .get_mut("responses")
                .and_then(|r| r.as_object_mut())
            {
                responses.insert(
                    "503".into(),
                    json!({
                        "description": "service_unavailable: a capability or caller-resolution check could not be completed.",
                        "content": content(reference("Error"))
                    }),
                );
            }
        }
    }

    let set_desc =
        |spec: &mut serde_json::Value, operation_id: &str, status: &str, description: &str| {
            for item in spec["paths"]
                .as_object_mut()
                .into_iter()
                .flatten()
                .map(|(_, item)| item)
            {
                for operation in item.as_object_mut().into_iter().flatten().map(|(_, op)| op) {
                    if operation.get("operationId").and_then(|v| v.as_str()) == Some(operation_id) {
                        if let Some(response) = operation
                            .get_mut("responses")
                            .and_then(|r| r.get_mut(status))
                        {
                            response["description"] = json!(description);
                        }
                    }
                }
            }
        };
    set_desc(
        spec,
        "createDashboard",
        "404",
        "brand_not_found, domain_not_found, or project_not_found (unknown or ambiguous X-Anseo-Project, or no header and not exactly one active project).",
    );
    for operation_id in [
        "getDashboard",
        "deleteDashboard",
        "pinDashboard",
        "unpinDashboard",
        "getDashboardData",
        "listDashboardShareLinks",
    ] {
        set_desc(
            spec,
            operation_id,
            "404",
            "dashboard_not_found or project_not_found (unknown or ambiguous X-Anseo-Project, or no header and not exactly one active project).",
        );
    }
    set_desc(
        spec,
        "getDashboardData",
        "400",
        "Invalid path parameter, invalid filter override, or invalid_parameters.",
    );
    set_desc(
        spec,
        "getDashboardData",
        "404",
        "dashboard_not_found, domain_not_found, or project_not_found (unknown or ambiguous X-Anseo-Project, or no header and not exactly one active project).",
    );
    set_desc(
        spec,
        "duplicateDashboard",
        "404",
        "dashboard_not_found or project_not_found (unknown or ambiguous X-Anseo-Project, or no header and not exactly one active project).",
    );
    set_desc(spec, "duplicateDashboard", "403", "Missing capability.");
    set_desc(
        spec,
        "duplicateDashboard",
        "422",
        "dashboard_limit_exceeded.",
    );
    set_desc(spec, "createDashboard", "422", "dashboard_limit_exceeded.");
    set_desc(spec, "addDashboardWidget", "422", "widget_limit_exceeded.");
    set_desc(
        spec,
        "addDashboardWidget",
        "404",
        "dashboard_not_found, brand_not_found, or project_not_found (unknown or ambiguous X-Anseo-Project, or no header and not exactly one active project).",
    );
    set_desc(
        spec,
        "updateDashboardWidget",
        "404",
        "dashboard_not_found, widget_not_found, brand_not_found, or project_not_found (unknown or ambiguous X-Anseo-Project, or no header and not exactly one active project).",
    );
    set_desc(
        spec,
        "deleteDashboardWidget",
        "404",
        "dashboard_not_found, widget_not_found, or project_not_found (unknown or ambiguous X-Anseo-Project, or no header and not exactly one active project).",
    );
    set_desc(
        spec,
        "updateDashboard",
        "404",
        "dashboard_not_found, domain_not_found, or project_not_found (unknown or ambiguous X-Anseo-Project, or no header and not exactly one active project).",
    );
    set_desc(
        spec,
        "setDashboardLayout",
        "404",
        "dashboard_not_found or project_not_found (unknown or ambiguous X-Anseo-Project, or no header and not exactly one active project).",
    );
    set_desc(
        spec,
        "setDashboardLayout",
        "400",
        "Invalid input, invalid path parameter, unknown_widget, or a SQL field.",
    );
    set_desc(
        spec,
        "createDashboardShareLink",
        "404",
        "dashboard_not_found or project_not_found (unknown or ambiguous X-Anseo-Project, or no header and not exactly one active project).",
    );
    set_desc(
        spec,
        "createDashboardShareLink",
        "400",
        "Invalid input, invalid path parameter, invalid_expiry, or a SQL field.",
    );
    set_desc(
        spec,
        "createDashboard",
        "400",
        "Invalid input, unknown template, or a SQL field.",
    );
    set_desc(
        spec,
        "updateDashboard",
        "400",
        "Invalid input, invalid path parameter, or a SQL field.",
    );
    set_desc(
        spec,
        "addDashboardWidget",
        "400",
        "Invalid input, unknown recipe, invalid path parameter, or a SQL field.",
    );
    set_desc(
        spec,
        "updateDashboardWidget",
        "400",
        "Invalid input, unknown recipe, invalid path parameter, or a SQL field.",
    );
    set_desc(
        spec,
        "revokeDashboardShareLink",
        "404",
        "dashboard_not_found, share_link_not_found, or project_not_found (unknown or ambiguous X-Anseo-Project, or no header and not exactly one active project).",
    );
    for operation_id in [
        "createDashboard",
        "addDashboardWidget",
        "updateDashboardWidget",
        "getDashboardData",
        "createDashboardShareLink",
    ] {
        set_desc(
            spec,
            operation_id,
            "503",
            "service_unavailable: a capability, brand, or caller-resolution check could not be completed.",
        );
    }

    spec["paths"]["/v1/shared/dashboards/{token}"]["get"] = json!({
        "operationId": "getSharedDashboard",
        "summary": "Public read-only view of a shared dashboard.",
        "description": "Also served at `/api/v1/shared/dashboards/{token}`. Every response carries `Cache-Control: no-store`, `X-Robots-Tag: noindex, nofollow` and `Referrer-Policy: no-referrer`.",
        "security": [],
        "parameters": [{ "name": "token", "in": "path", "required": true, "schema": string }],
        "responses": {
            "200": { "description": "Dashboard and widget data.", "content": content(reference("SharedDashboard")) },
            "404": { "description": "Unknown, expired or revoked link, or a link whose dashboard was deleted.", "content": content(reference("Error")) },
            "429": {
                "description": "rate_limited: too many renders for this share link or its organization. No widget was rendered; retry after the number of seconds in `Retry-After`.",
                "headers": { "Retry-After": { "description": "Seconds to wait before retrying.", "schema": { "type": "integer", "minimum": 1 } } },
                "content": content(reference("Error"))
            }
        }
    });
    if let Some(paths) = spec["paths"].as_object_mut() {
        for (path, item) in paths.iter_mut() {
            if !path.starts_with("/v1/dashboard") && path != "/v1/shared/dashboards/{token}" {
                continue;
            }
            for operation in item
                .as_object_mut()
                .into_iter()
                .flat_map(|o| o.values_mut())
            {
                if let Some(responses) = operation
                    .get_mut("responses")
                    .and_then(|r| r.as_object_mut())
                {
                    responses.insert(
                        "500".into(),
                        json!({
                            "description": "internal_error: the request could not be completed.",
                            "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Error" } } }
                        }),
                    );
                }
            }
        }
    }
}

/// Story 69.1 — every governed analytics route is also mounted under `/api/v1`.
fn document_api_alias(spec: &mut serde_json::Value) {
    let Some(paths) = spec["paths"].as_object_mut() else {
        return;
    };
    for (path, item) in paths.iter_mut() {
        if !is_governed_analytics_path(path) {
            continue;
        }
        let note =
            format!("Also served at `/api{path}` with identical authentication and schemas.");
        for operation in item
            .as_object_mut()
            .into_iter()
            .flat_map(|o| o.values_mut())
        {
            operation["description"] = serde_json::Value::String(note.clone());
        }
    }
}

fn is_governed_analytics_path(path: &str) -> bool {
    [
        "/v1/analytics/recipes",
        "/v1/analytics/metrics",
        "/v1/analytics/ask",
        "/v1/analytics/byok",
    ]
    .iter()
    .any(|prefix| {
        path.strip_prefix(prefix)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
    })
}

/// Story 65.3 — operator Run Credit and Stripe event routes.
fn add_operator_billing(spec: &mut serde_json::Value) {
    use serde_json::Value;

    fn reference(schema: &str) -> Value {
        json!({ "$ref": format!("#/components/schemas/{schema}") })
    }
    fn array(schema: &str) -> Value {
        json!({ "type": "array", "items": reference(schema) })
    }
    /// An object whose properties are all present in every response.
    fn shape(properties: Value) -> Value {
        let required: Vec<&String> = properties
            .as_object()
            .into_iter()
            .flat_map(|p| p.keys())
            .collect();
        json!({ "type": "object", "required": required, "properties": properties })
    }
    fn response(description: &str, schema: &str) -> Value {
        json!({
            "description": description,
            "content": { "application/json": { "schema": reference(schema) } }
        })
    }
    fn path_parameter(name: &str, schema: &Value) -> Value {
        json!({ "name": name, "in": "path", "required": true, "schema": schema })
    }
    fn query(name: &str, schema: Value, description: &str) -> Value {
        json!({ "name": name, "in": "query", "required": false, "schema": schema, "description": description })
    }

    let string = json!({ "type": "string" });
    let uuid = json!({ "type": "string", "format": "uuid" });
    let time = json!({ "type": "string", "format": "date-time" });
    let boolean = json!({ "type": "boolean" });
    let nullable = |mut schema: Value, description: &str| {
        schema["nullable"] = json!(true);
        schema["description"] = json!(description);
        schema
    };
    let qcr = json!({ "type": "integer", "format": "int32", "description": "Quarter-credits: 4 are one credit." });
    let credits = json!({ "type": "string", "pattern": r"^-?\d+\.(00|25|50|75)$", "description": "The same amount in credits, as an exact decimal string." });
    let count = json!({ "type": "integer", "minimum": 0 });
    let next_cursor = nullable(
        string.clone(),
        "Pass as `cursor` to read the next page. Null on the last page.",
    );
    let bucket = json!({ "type": "string", "enum": ["monthly", "topup"] });
    let attempt_outcomes = json!([
        "received",
        "processed",
        "duplicate",
        "ignored_stale",
        "ignored_unhandled",
        "failed"
    ]);
    let outcome = json!({ "type": "string", "enum": attempt_outcomes, "description": "`received` means that no result is recorded: the attempt is running, was interrupted, or its result could not be written." });
    let failure_reason = nullable(
        string.clone(),
        "A fixed code for `failed`, `ignored_stale` and `ignored_unhandled`. Null for the other outcomes.",
    );

    let schemas = json!({
        "OperatorTopupBucket": shape(json!({
            "allocation_id": uuid, "sku": string,
            "purchased_qcr": qcr, "purchased_credits": credits,
            "remaining_qcr": qcr, "remaining_credits": credits,
            "created_at": time, "expires_at": time
        })),
        "OperatorOrgCredits": shape(json!({
            "org_id": uuid, "slug": string, "name": string,
            "plan": { "type": "string", "enum": ["free", "starter", "pro", "agency", "enterprise"] },
            "monthly_allowance_qcr": nullable(qcr.clone(), "The plan's monthly allowance in quarter-credits. Null means unlimited."),
            "monthly_allowance_credits": nullable(credits.clone(), "The plan's monthly allowance in credits. Null means unlimited."),
            "monthly_remaining_qcr": qcr, "monthly_remaining_credits": credits,
            "monthly_reset_at": nullable(time.clone(), "Null when the organization has no balance yet."),
            "topup_remaining_qcr": qcr, "topup_remaining_credits": credits,
            "topup_buckets": { "type": "array", "items": reference("OperatorTopupBucket"), "description": "Unexpired purchases, soonest expiry first." }
        })),
        "OperatorOrgCreditsPage": shape(json!({
            "organizations": array("OperatorOrgCredits"),
            "next_cursor": nullable(string.clone(), "Pass as `cursor` to read the next page. Set whenever this page is full, so the next page can be empty.")
        })),
        "OperatorCreditLedgerEntry": shape(json!({
            "id": uuid, "delta_qcr": qcr, "delta_credits": credits, "bucket": bucket,
            "reason": string,
            "ref_id": nullable(string.clone(), "A reference to what caused the entry; for `manual_adjustment` the idempotency key. Null when the entry names none."),
            "engine_tier": nullable(string.clone(), "Engine tier of a run debit or its refund. Null for other entries, and when the debit named no tier."),
            "topup_allocation_id": nullable(uuid.clone(), "The top-up purchase the entry belongs to. Null for the monthly bucket, and when no single purchase is recorded in this field. Some `topup_expiry` entries name the purchase in `ref_id` instead."),
            "expires_at": nullable(time.clone(), "Expiry of the credits a top-up purchase added. Null for other entries."),
            "created_at": time
        })),
        "OperatorCreditLedgerPage": shape(json!({
            "org_id": uuid, "entries": array("OperatorCreditLedgerEntry"), "next_cursor": next_cursor
        })),
        "OperatorCreditAdjustmentRequest": {
            "type": "object",
            "additionalProperties": false,
            "required": ["delta_qcr", "bucket", "reason", "idempotency_key"],
            "properties": {
                "delta_qcr": { "type": "integer", "format": "int32", "description": "Quarter-credits to add, or to remove when negative. Not zero, and not below -2147483647. Only negative values are accepted for bucket `topup`." },
                "bucket": bucket,
                "reason": { "type": "string", "minLength": 1, "description": "Not blank, at most 1000 bytes. Surrounding whitespace is removed." },
                "idempotency_key": { "type": "string", "minLength": 1, "description": "Not blank, at most 200 bytes. Surrounding whitespace is removed. Unique within the organization." }
            }
        },
        "OperatorCreditAdjustment": shape(json!({
            "id": uuid, "org_id": uuid, "delta_qcr": qcr, "delta_credits": credits,
            "bucket": bucket, "reason": string, "idempotency_key": string, "actor": string,
            "monthly_remaining_qcr": qcr, "monthly_remaining_credits": credits,
            "topup_remaining_qcr": qcr, "topup_remaining_credits": credits,
            "created_at": time
        })),
        "OperatorCreditAdjustmentResult": shape(json!({
            "replayed": { "type": "boolean", "description": "True when the idempotency key was used before; `adjustment` is then the first result." },
            "adjustment": reference("OperatorCreditAdjustment")
        })),
        "OperatorStripeEvent": shape(json!({
            "event_id": string, "event_type": string,
            "org_id": nullable(uuid.clone(), "The organization recorded for the event. Null when no attempt resolved one, or when no result that names one is recorded."),
            "outcome": outcome, "failure_reason": failure_reason,
            "source": { "type": "string", "enum": ["global", "org_path"], "description": "The webhook route whose rules a replay follows: `/v1/webhooks/stripe` or the one with the organization in its path. It is the route of the last logged delivery that started before the outcome was `processed` or `ignored_stale`." },
            "replayable": { "type": "boolean", "description": "The event type has a handler and the stored payload holds everything processing reads. An `ignored_unhandled` event is not replayed even so." },
            "replay_count": count, "duplicate_count": count,
            "received_at": { "type": "string", "format": "date-time", "description": "When the first logged delivery was recorded. Later deliveries do not change it." },
            "updated_at": time
        })),
        "OperatorStripeEventAttempt": shape(json!({
            "id": uuid,
            "kind": { "type": "string", "enum": ["delivery", "replay"] },
            "actor": nullable(string.clone(), "The operator who replayed the event. Null for a delivery."),
            "reason": nullable(string.clone(), "Why the event was replayed. Null for a delivery."),
            "outcome": outcome, "failure_reason": failure_reason,
            "started_at": time,
            "finished_at": nullable(time.clone(), "Null while no result is recorded.")
        })),
        "OperatorStripeEventPage": shape(json!({
            "events": array("OperatorStripeEvent"), "next_cursor": next_cursor
        })),
        "OperatorStripeEventDetail": shape(json!({
            "event": reference("OperatorStripeEvent"),
            "payload": { "type": "object", "description": "The stored part of the event: fields from an allow-list. For an event type without a handler only the id, type and time." },
            "attempts": { "type": "array", "items": reference("OperatorStripeEventAttempt"), "description": "Newest first, at most 200." },
            "attempts_truncated": boolean
        })),
        "OperatorStripeReplayRequest": {
            "type": "object",
            "additionalProperties": false,
            "required": ["reason"],
            "properties": { "reason": { "type": "string", "minLength": 1, "description": "Not blank, at most 1000 bytes. Surrounding whitespace is removed." } }
        },
        "OperatorStripeReplayResult": shape(json!({
            "replay": shape(json!({
                "id": uuid, "actor": string, "reason": string,
                "outcome": { "type": "string", "enum": ["processed", "duplicate", "ignored_stale", "ignored_unhandled", "failed"] },
                "failure_reason": failure_reason
            })),
            "event": reference("OperatorStripeEvent")
        }))
    });
    if let (Some(target), Value::Object(schemas)) =
        (spec["components"]["schemas"].as_object_mut(), schemas)
    {
        target.extend(schemas);
    }

    let actor = json!({
        "name": "X-Anseo-Operator-Actor", "in": "header", "required": true,
        "schema": { "type": "string", "minLength": 1 },
        "description": "The person making the request. Recorded with balance and ledger reads, applied adjustments and started replays. ASCII text, at most 200 bytes."
    });
    let limit = query(
        "limit",
        json!({ "type": "integer", "default": 50, "minimum": 1, "maximum": 200 }),
        "Page size.",
    );
    let cursor = query(
        "cursor",
        string.clone(),
        "`next_cursor` of the previous page.",
    );
    let from = query("from", time.clone(), "Inclusive.");
    let to = query("to", time.clone(), "Exclusive.");
    let org_id = path_parameter("org_id", &uuid);
    let event_id = path_parameter("event_id", &string);

    // Every route: the operator credential, the actor, the 503 without a
    // configured credential and a plain 500.
    let operation = |operation_id: &str,
                     summary: &str,
                     parameters: Vec<&Value>,
                     responses: Value| {
        let mut all = vec![&actor];
        all.extend(parameters);
        let mut operation = json!({
            "operationId": operation_id,
            "summary": summary,
            "description": "Needs the operator key (ANSEO_OPERATOR_API_KEY) in X-Anseo-API-Key. The 401 for a missing key and the 403 for any other key have an empty body. On a hosted deployment a bearer token sent together with the key is a 400 `mixed_credentials`, with `detail` instead of `message`.",
            "parameters": all,
            "responses": {
                "401": { "description": "No key, or `operator_actor_required`." },
                "403": { "description": "The key is not the operator key." },
                "500": response("`storage_error`.", "Error"),
                "503": { "description": "The operator key is not configured. Empty body." }
            }
        });
        if let (Some(target), Value::Object(responses)) =
            (operation["responses"].as_object_mut(), responses)
        {
            target.extend(responses);
        }
        operation
    };
    let body = |mut operation: Value, schema: &str| {
        operation["requestBody"] = json!({
            "required": true,
            "content": { "application/json": { "schema": reference(schema) } }
        });
        operation["responses"]["413"] = response("`invalid_body`: the body is too large.", "Error");
        operation["responses"]["415"] =
            response("`invalid_body`: the content type is not JSON.", "Error");
        operation
    };

    let paths = json!({
        "/v1/operator/credits/orgs": { "get": operation(
            "operatorListOrgCredits",
            "Run Credit balances of all organizations, newest organization first. Each organization returned gets an audit event.",
            vec![&limit, &cursor],
            json!({
                "200": response("OK", "OperatorOrgCreditsPage"),
                "400": response("`invalid_limit`, `invalid_cursor`, `invalid_parameter` or `invalid_operator_actor`.", "Error")
            }),
        ) },
        "/v1/operator/credits/orgs/{org_id}/ledger": { "get": operation(
            "operatorListCreditLedger",
            "Run Credit ledger of one organization, newest first. Each page read gets an audit event.",
            vec![
                &org_id,
                &query("bucket", bucket.clone(), "Only this bucket."),
                &query("reason", string.clone(), "Only this exact ledger reason."),
                &from, &to, &limit, &cursor,
            ],
            json!({
                "200": response("OK", "OperatorCreditLedgerPage"),
                "400": response("`invalid_org_id`, `invalid_bucket`, `invalid_range`, `invalid_limit`, `invalid_cursor`, `invalid_parameter` or `invalid_operator_actor`.", "Error"),
                "404": response("`org_not_found`.", "Error")
            }),
        ) },
        "/v1/operator/credits/orgs/{org_id}/adjustments": { "post": body(operation(
            "operatorAdjustCredits",
            "Add or remove Run Credits of one organization. Writes one `manual_adjustment` ledger entry and one audit event, once per idempotency key.",
            vec![&org_id],
            json!({
                "200": response("The idempotency key was used before for the same adjustment; nothing changed.", "OperatorCreditAdjustmentResult"),
                "201": response("Applied.", "OperatorCreditAdjustmentResult"),
                "400": response("`invalid_org_id`, `invalid_body`, `invalid_delta_qcr`, `invalid_bucket`, `invalid_reason`, `invalid_idempotency_key` or `invalid_operator_actor`.", "Error"),
                "404": response("`org_not_found`.", "Error"),
                "409": response("`insufficient_credits`, or `idempotency_key_conflict` when the key was used for a different delta, bucket or reason. Invalid input (400) and a positive top-up delta (422) are refused before the key is looked up. Nothing is written.", "Error"),
                "422": response("`topup_credit_not_supported` or `balance_out_of_range`. Nothing is written.", "Error")
            }),
        ), "OperatorCreditAdjustmentRequest") },
        "/v1/operator/stripe/events": { "get": operation(
            "operatorListStripeEvents",
            "Logged Stripe events, newest `received_at` first. One entry per event id.",
            vec![
                &query("type", string.clone(), "Only this exact event type."),
                &query("outcome", json!({ "type": "string", "enum": attempt_outcomes }), "Only this outcome. `duplicate` also finds events with a `duplicate_count` above zero, whatever their own outcome is."),
                &query("org_id", uuid.clone(), "Only events recorded for this organization."),
                &from, &to, &limit, &cursor,
            ],
            json!({
                "200": response("OK", "OperatorStripeEventPage"),
                "400": response("`invalid_outcome`, `invalid_org_id`, `invalid_range`, `invalid_limit`, `invalid_cursor`, `invalid_parameter` or `invalid_operator_actor`.", "Error")
            }),
        ) },
        "/v1/operator/stripe/events/{event_id}": { "get": operation(
            "operatorGetStripeEvent",
            "One logged Stripe event with its stored payload, deliveries and replays.",
            vec![&event_id],
            json!({
                "200": response("OK", "OperatorStripeEventDetail"),
                "400": response("`invalid_operator_actor`.", "Error"),
                "404": response("`stripe_event_not_found`.", "Error")
            }),
        ) },
        "/v1/operator/stripe/events/{event_id}/replay": { "post": body(operation(
            "operatorReplayStripeEvent",
            "Process a logged Stripe event again, with the code of the webhook routes. An event that was handled before, applied or skipped as `ignored_stale`, grants nothing: it is a `duplicate`, or `failed` when something goes wrong before the duplicate test is done.",
            vec![&event_id],
            json!({
                "200": response("The replay ran and was recorded. `replay.outcome` can be `failed`.", "OperatorStripeReplayResult"),
                "400": response("`invalid_body`, `invalid_reason` or `invalid_operator_actor`.", "Error"),
                "404": response("`stripe_event_not_found`.", "Error"),
                "409": response("`event_not_replayable`: the event was `ignored_unhandled`.", "Error"),
                "422": response("`stored_payload_incomplete`: the event was not `ignored_unhandled`, but its type has no handler, or the stored payload does not hold everything processing reads.", "Error")
            }),
        ), "OperatorStripeReplayRequest") }
    });
    if let (Some(target), Value::Object(paths)) = (spec["paths"].as_object_mut(), paths) {
        target.extend(paths);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spec_has_openapi_field_and_components() {
        let spec = build_spec();
        assert_eq!(spec["openapi"], "3.0.3");
        assert!(spec["components"]["schemas"].is_object());
        assert!(spec["components"]["securitySchemes"]["ApiKeyAuth"].is_object());
    }

    #[test]
    fn spec_declares_x_anseo_api_key_security_scheme() {
        let spec = build_spec();
        assert_eq!(
            spec["components"]["securitySchemes"]["ApiKeyAuth"]["name"],
            "X-Anseo-API-Key"
        );
    }

    #[test]
    fn spec_includes_phase_2_paths() {
        let spec = build_spec();
        for path in [
            "/v1/healthz",
            "/v1/runs",
            "/v1/citations/summary",
            "/v1/visibility/trend",
            "/v1/prompt-runs",
            "/v1/projects/{project_id}/events",
        ] {
            assert!(spec["paths"][path].is_object(), "spec missing path {path}");
        }
    }

    #[test]
    fn spec_includes_story_19_6_recommendation_paths() {
        let spec = build_spec();
        for path in [
            "/v1/recommendations",
            "/v1/recommendations/generate",
            "/v1/recommendations/metrics",
            "/v1/recommendations/{id}",
            "/v1/recommendations/{id}/state",
        ] {
            assert!(spec["paths"][path].is_object(), "spec missing path {path}");
        }
        assert!(
            spec["paths"]["/v1/recommendations/generate"]["post"]["responses"]["202"].is_object()
        );
        assert!(
            spec["paths"]["/v1/recommendations/{id}/state"]["patch"]["responses"]["409"]
                .is_object()
        );
    }

    #[test]
    fn spec_includes_story_47_4_analytics_paths() {
        let spec = build_spec();
        for (path, op_id) in [
            ("/v1/analytics/site-overview", "analyticsSiteOverview"),
            ("/v1/analytics/funnels", "analyticsFunnels"),
        ] {
            let get = &spec["paths"][path]["get"];
            assert!(get.is_object(), "spec missing analytics path {path}");
            assert_eq!(get["operationId"], op_id);
            // Operator-scoped: API-key/401 secured, period query param, JSON 200.
            assert!(get["responses"]["200"].is_object());
            assert_eq!(
                get["responses"]["401"]["$ref"],
                "#/components/responses/Unauthorized"
            );
            assert_eq!(get["parameters"][0]["name"], "period");
        }
    }

    #[test]
    fn spec_includes_operator_billing_paths() {
        let spec = build_spec();
        for (path, method) in [
            ("/v1/operator/credits/orgs", "get"),
            ("/v1/operator/credits/orgs/{org_id}/ledger", "get"),
            ("/v1/operator/credits/orgs/{org_id}/adjustments", "post"),
            ("/v1/operator/stripe/events", "get"),
            ("/v1/operator/stripe/events/{event_id}", "get"),
            ("/v1/operator/stripe/events/{event_id}/replay", "post"),
        ] {
            let operation = &spec["paths"][path][method];
            assert!(operation.is_object(), "spec missing {method} {path}");
            assert_eq!(operation["parameters"][0]["name"], "X-Anseo-Operator-Actor");
            for status in ["200", "401", "403", "500"] {
                assert!(
                    operation["responses"][status].is_object(),
                    "{path} {status}"
                );
            }
        }
    }

    #[test]
    fn spec_includes_governed_analytics_paths() {
        let spec = build_spec();
        for (path, method) in [
            ("/v1/analytics/recipes", "get"),
            ("/v1/analytics/recipes/{recipe_id}", "get"),
            ("/v1/analytics/recipes/{recipe_id}/run", "post"),
            ("/v1/analytics/metrics", "get"),
            ("/v1/analytics/ask", "post"),
            ("/v1/analytics/byok", "get"),
            ("/v1/analytics/byok", "post"),
            ("/v1/analytics/byok", "delete"),
            ("/v1/analytics/byok/use-managed-default", "post"),
        ] {
            assert!(
                spec["paths"][path][method]["operationId"].is_string(),
                "spec missing {method} {path}"
            );
        }
        // Every schema reference resolves.
        let serialized = serde_json::to_string(&spec).unwrap();
        for reference in serialized.split("#/components/schemas/").skip(1) {
            let name = reference.split('"').next().unwrap_or_default();
            assert!(
                spec["components"]["schemas"][name].is_object(),
                "unresolved schema {name}"
            );
        }
    }

    #[test]
    fn widget_spec_is_typed_and_the_api_alias_is_documented() {
        let spec = build_spec();
        let schemas = &spec["components"]["schemas"];
        let widget = &schemas["WidgetSpec"]["properties"];
        for (field, name) in [
            ("table", "AnalyticsTable"),
            ("provenance", "AnalyticsProvenance"),
        ] {
            assert_eq!(
                widget[field]["$ref"],
                format!("#/components/schemas/{name}")
            );
        }
        for (field, name) in [
            ("series", "AnalyticsSeries"),
            ("kpi_summary", "AnalyticsKpi"),
        ] {
            assert_eq!(
                widget[field]["items"]["$ref"],
                format!("#/components/schemas/{name}")
            );
        }
        assert_eq!(
            widget["axes"]["properties"]["x"]["$ref"],
            "#/components/schemas/AnalyticsAxis"
        );
        let answer = &schemas["AnalyticsAskResponse"]["properties"]["widget"];
        assert_eq!(answer["nullable"], true);
        assert_eq!(
            answer["oneOf"][0]["$ref"],
            "#/components/schemas/WidgetSpec"
        );

        let mut documented = 0;
        for (path, item) in spec["paths"].as_object().unwrap() {
            if !is_governed_analytics_path(path) {
                continue;
            }
            for operation in item.as_object().unwrap().values() {
                let note = operation["description"].as_str().unwrap_or_default();
                assert!(note.contains(&format!("`/api{path}`")), "{path}");
                documented += 1;
            }
        }
        assert_eq!(documented, 9);
    }

    #[test]
    fn spec_includes_dashboard_paths() {
        let spec = build_spec();
        let operations: usize = spec["paths"]
            .as_object()
            .unwrap()
            .iter()
            .filter(|(path, _)| {
                path.starts_with("/v1/dashboard") || path.starts_with("/v1/shared/")
            })
            .map(|(_, item)| item.as_object().unwrap().len())
            .sum();
        assert_eq!(operations, 18);
        assert_eq!(
            spec["paths"]["/v1/shared/dashboards/{token}"]["get"]["security"],
            serde_json::json!([])
        );
    }

    #[test]
    fn spec_includes_suite_prompts_path() {
        let spec = build_spec();
        let get = &spec["paths"]["/v1/suite/prompts"]["get"];
        assert!(get.is_object(), "spec missing /v1/suite/prompts");
        assert_eq!(get["operationId"], "listSuitePrompts");
        assert!(get["responses"]["200"].is_object());
        assert_eq!(
            get["responses"]["401"]["$ref"],
            "#/components/responses/Unauthorized"
        );
        assert_eq!(
            get["responses"]["200"]["content"]["application/json"]["schema"]["items"]["$ref"],
            "#/components/schemas/SuitePromptSummary"
        );
    }

    #[test]
    fn prompt_runs_post_returns_202() {
        let spec = build_spec();
        let post = &spec["paths"]["/v1/prompt-runs"]["post"];
        assert!(post["responses"]["202"].is_object());
    }

    #[test]
    fn all_response_refs_resolve_to_declared_components() {
        // Every `$ref: "#/components/responses/X"` in the spec must
        // have a matching component declaration. A drift here would
        // produce a spec that fails any conforming OpenAPI validator.
        let spec = build_spec();
        let serialized = serde_json::to_string(&spec).unwrap();
        let declared: Vec<String> = spec["components"]["responses"]
            .as_object()
            .map(|m| m.keys().cloned().collect())
            .unwrap_or_default();
        let needle = "#/components/responses/";
        let mut start = 0;
        while let Some(pos) = serialized[start..].find(needle) {
            let after = start + pos + needle.len();
            let end = serialized[after..]
                .find('"')
                .map(|e| after + e)
                .unwrap_or(serialized.len());
            let referenced = serialized[after..end].to_string();
            assert!(
                declared.contains(&referenced),
                "spec $refs `{referenced}` but no such component declared"
            );
            start = end;
        }
        // Pin the explicit Unauthorized name too so a future rename
        // surfaces in both places.
        assert!(declared.iter().any(|n| n == "Unauthorized"));
    }

    #[test]
    fn spec_serializes_to_pretty_json() {
        // Pin that the spec is serializable as pretty JSON — the CI
        // drift check (Story 12.3 follow-up) compares byte-equal
        // against the committed openapi.json.
        let spec = build_spec();
        let pretty = serde_json::to_string_pretty(&spec).unwrap();
        assert!(pretty.contains("\n"), "pretty JSON must have newlines");
        // Round-trip back to value.
        let back: serde_json::Value = serde_json::from_str(&pretty).unwrap();
        assert_eq!(back, spec);
    }
}
