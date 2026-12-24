# Nightly — Delivery 1 Architecture Specification

> **Product:** Nightly (`nightly.nite.tec.br`)
> **Date:** 2026-12-23
> **Status:** Approved for localhost implementation (Delivery 1)
> **Source Requirements:** [NITE_PaaS_IA_Requisitos_Tecnicos.md](../../NITE_PaaS_IA_Requisitos_Tecnicos.md)

## 1. Scope & Non-Negotiable Safety Boundaries

Delivery 1 builds the local foundation of Nightly with zero mutations on the Proxmox cluster:

- **Proxmox Cluster Endpoints:** `https://10.77.0.1:8006` and `https://10.77.0.2:8006` (online cluster nodes); `10.77.0.3` (`datacenter03`) is registered as offline in the 3-node cluster.
- **Read-Only Guarantee:** `ProxmoxReadOnlyClient` implements HTTP `GET` exclusively (`/api2/json/version`, `/api2/json/cluster/status`, `/api2/json/cluster/resources`). No `POST`, `PUT`, `PATCH`, or `DELETE` method exists in the client. Recommended token role is `PVEAuditor` with privilege separation enabled.
- **Zero Hardcoded Secrets:** Credentials and API keys live exclusively in `.env` (gitignored) and are wrapped in `secrecy::SecretString` at runtime with log/audit redaction.

## 2. Monorepo & Layer Boundaries

- `crates/domain`: Pure domain types (`Tenant`, `User`, `Role`, `Permission`, `Project`, `QuotaLimits`, `Task`, `AuditEvent`, `ClusterOverview`). No HTTP or SQL dependencies.
- `crates/policy`: Deterministic authorization (`rbac`), hierarchical quota calculation & delta evaluation (`quota`), and action risk classification (`risk`).
- `crates/observability`: Structured `tracing`, Prometheus metrics recorder, and secret redaction utility.
- `crates/api-contract`: Versioned `/api/v1` DTOs with `utoipa::ToSchema` for OpenAPI generation.
- `crates/infrastructure`: PostgreSQL repositories (`sqlx`), transactional quota reservation (`SELECT ... FOR UPDATE`), VMID allocator, append-only audit persistence, and `ProxmoxReadOnlyClient` with automatic failover.
- `crates/queue`: Persistent job queue backed by `apalis-postgres`, decoupled behind a `TaskQueue` interface, synced with domain `tasks` and `task_events` tables.
- `crates/ai`: `ModelProvider` trait with `Ollama`, `Google Gemini`, `OpenAI`/compatible, and `Anthropic Claude` adapters, hybrid routing (`local-first` / `external-first`), closed JSON-Schema-validated read-only tool catalog, secret redaction, and `<observed_data>` prompt-injection isolation.
- `crates/application`: Shared application state and orchestration helpers.
- `services/api`: Axum REST API + SSE (`127.0.0.1:3001`), OpenAPI export (`--export-openapi`), and Microsoft Entra ID OIDC + PKCE session auth.
- `services/worker`: Separate Rust executable consuming `PlatformJob` from `apalis-postgres`, performing stale-task recovery on startup.
- `apps/web`: Next.js App Router + TypeScript frontend (`localhost:3000`) using exact `https://nite.tec.br` color tokens (`--nite-*`), `Sora`/`Geist`/`Geist Mono` typography, TanStack Query, and types generated from OpenAPI via `openapi-typescript`.

## 3. Authentication & Multi-Tenancy

- **Primary Auth:** Microsoft Entra ID OIDC Authorization Code + PKCE (`GET /api/v1/auth/oidc/login` and `/callback`), persisting server-side sessions in PostgreSQL with `HttpOnly`, `SameSite=Lax` cookies (`Secure` when `APP_ENV != development`).
- **Development-Only Bypass:** `POST /api/v1/auth/dev-login` is enabled exclusively when `APP_ENV=development`, `NIGHTLY_DEV_AUTH_BYPASS=true`, and the API bind host is loopback (`127.0.0.1`, `::1`, or `localhost`). Every bypass login is recorded in `audit_events`.
- **Tenant Scoping:** Every authenticated request resolves `AuthContext { user_id, tenant_id, role, csrf_token }` from the PostgreSQL session. Client-supplied `tenant_id` headers/parameters are ignored. Initial tenant is `NITE` (`slug = "nite"`).

## 4. Transactional Quota Reservation Protocol

1. Begin PostgreSQL transaction.
2. Lock `tenants` row (and `projects` row when project-scoped) with `SELECT ... FOR UPDATE` in deterministic order.
3. Compute active allocations (`resource_allocations`) + active non-expired reservations (`quota_reservations`).
4. Compute effective limits across `platform -> tenant -> user -> project` (minimum ceiling per dimension unless `explicit_override = true`).
5. Reject with exact dimension/available/requested details if exceeded; otherwise insert `quota_reservations` and `tasks` atomically and commit.

Initial sandbox tenant quota values are explicitly labeled as configurable placeholders pending the verified cluster capacity inventory.

## 5. AI Read-Only Tool Pipeline

`LLM tool call -> JSON Schema validation -> Tool allowlist check -> AuthContext RBAC check -> Tool execution (read-only) -> Wrap output in <observed_data> -> Audit event in ai_tool_calls & audit_events`.

Maximum of 4 tool-call hops per user turn. External providers receive redacted prompts/results only.
