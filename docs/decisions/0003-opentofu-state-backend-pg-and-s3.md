# ADR 0003: OpenTofu State Backend (`pg` Default + Optional `s3`)

- **Status:** Accepted
- **Date:** 2026-12-23

## Context

The initial architecture planned MinIO as an S3-compatible remote state backend for OpenTofu. During Delivery 2 setup on 2026-12-23, `dl.min.io` returned HTTP `410 Gone`, stating that open-source MinIO Server, Client (`mc`), and KES are archived and no longer receive security updates or binary downloads.

Additionally, Nightly targets low RAM overhead on NITE's Proxmox hosts (`datacenter01` / `datacenter02`, ~15.6 GiB RAM each) and must behave identically between Windows `localhost` and future Linux VM/LXC deployment.

## Decision

1. Default OpenTofu remote state to OpenTofu's first-party **`backend "pg"`** (`TOFU_STATE_BACKEND=pg`, schema `nightly_tofu_state`) on the existing PostgreSQL 18 instance:
   - Native PostgreSQL advisory locking prevents concurrent `apply`/`destroy` races without an extra service.
   - Zero additional RAM footprint or daemon lifecycle to manage on Windows or Linux.
   - Backed up automatically alongside domain records, tasks, and audit events.
2. Persist an append-only state snapshot in `tofu_state_versions` after every successful `apply`/`destroy` (`tofu state pull`) to preserve full versioned state history.
3. Retain configurable **`backend "s3"`** support (`TOFU_STATE_BACKEND=s3`, `use_lockfile = true`) in `OpenTofuRunner` so NITE can switch to an actively maintained S3-compatible store (e.g., Garage, SeaweedFS, Ceph RGW, or Cloudflare R2) in the future without refactoring application code.

## Consequences

- Fewer moving parts, zero archived dependencies, and immediate parity between Windows dev and Linux production.
- Credentials (`PG_CONN_STR` or `AWS_*` and `PROXMOX_VE_API_TOKEN`) are injected solely via child-process environment variables and never written to `.tf` or `.tfvars.json` files.
