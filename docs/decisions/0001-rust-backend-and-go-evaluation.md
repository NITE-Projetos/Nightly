# ADR 0001: Rust Initial Backend and Future Go Evaluation Criteria

- **Status:** Accepted
- **Date:** 2026-12-23

## Context

Nightly (`nightly.nite.tec.br`) requires a low-memory, strongly typed control plane for Proxmox VE infrastructure, transactional quota enforcement, persistent queues, and policy-gated AI orchestration. The project owner also explicitly prioritized learning and shipping the MVP in Rust as a single backend stack.

## Decision

Implement the entire MVP backend (API server, worker, domain logic, policy engine, queue integration, Proxmox client, and AI orchestrator) as a modular Rust workspace (`Tokio` + `Axum` + `SQLx` + `Apalis`).

Maintain strict language-portability boundaries from commit 1:
1. Versioned REST/JSON contracts under `/api/v1` described via OpenAPI (`utoipa`).
2. Frontend TypeScript types generated strictly from OpenAPI (`openapi-typescript`).
3. PostgreSQL as the single source of truth for domain state, tasks, quotas, and audit logs.
4. Business rules isolated in `crates/domain` and `crates/policy`, separate from Axum handlers.
5. External integrations (`Proxmox`, `Apalis`, `LLM providers`) wrapped behind traits/adapters.
6. No parallel Go services introduced in the MVP.

## Consequences & Re-evaluation Criteria

Re-evaluating Go (total or partial migration) requires an explicit ADR and reproducible benchmarks covering:
- Measured API and worker RAM/CPU footprint on NITE hardware under representative load.
- Delivery velocity, code review effort, and bug-fix lead time across the team.
- Onboarding difficulty and number of maintainers comfortable with Rust.
- Latency and stability under concurrent operations.
- Concrete operational benefit outweighing dual-maintenance migration cost.
