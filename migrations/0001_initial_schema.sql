-- Nightly (nightly.nite.tec.br) — Initial Database Schema
-- Delivery 1: Multi-tenancy, Entra ID OIDC auth, RBAC, projects, transactional quotas,
-- central VMID allocator, persistent task ledger, read-only AI audit, and append-only audit log.

CREATE EXTENSION IF NOT EXISTS pgcrypto;

CREATE TABLE tenants (
    id          UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    slug        TEXT NOT NULL UNIQUE,
    name        TEXT NOT NULL,
    status      TEXT NOT NULL DEFAULT 'active' CHECK (status IN ('active', 'suspended')),
    created_at  TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at  TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE TABLE users (
    id           UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    issuer       TEXT NOT NULL,
    subject      TEXT NOT NULL,
    email        TEXT NOT NULL,
    display_name TEXT NOT NULL,
    status       TEXT NOT NULL DEFAULT 'active' CHECK (status IN ('active', 'disabled')),
    created_at   TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at   TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (issuer, subject)
);

CREATE TABLE tenant_memberships (
    tenant_id  UUID NOT NULL REFERENCES tenants(id) ON DELETE CASCADE,
    user_id    UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    role       TEXT NOT NULL CHECK (role IN ('platform_admin', 'tenant_admin', 'project_admin', 'developer', 'viewer')),
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    PRIMARY KEY (tenant_id, user_id)
);

CREATE TABLE oidc_auth_states (
    state          TEXT PRIMARY KEY,
    nonce          TEXT NOT NULL,
    pkce_verifier  TEXT NOT NULL,
    redirect_after TEXT,
    expires_at     TIMESTAMPTZ NOT NULL,
    created_at     TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE TABLE sessions (
    id               UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    token_hash       TEXT NOT NULL UNIQUE,
    user_id          UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    active_tenant_id UUID NOT NULL REFERENCES tenants(id) ON DELETE CASCADE,
    csrf_token       TEXT NOT NULL,
    ip_address       TEXT,
    user_agent       TEXT,
    expires_at       TIMESTAMPTZ NOT NULL,
    created_at       TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX idx_sessions_user ON sessions(user_id);
CREATE INDEX idx_sessions_expires ON sessions(expires_at);

CREATE TABLE projects (
    id          UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    tenant_id   UUID NOT NULL REFERENCES tenants(id) ON DELETE RESTRICT,
    slug        TEXT NOT NULL,
    name        TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    status      TEXT NOT NULL DEFAULT 'active' CHECK (status IN ('active', 'archived')),
    created_by  UUID REFERENCES users(id) ON DELETE SET NULL,
    created_at  TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at  TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (tenant_id, slug),
    UNIQUE (id, tenant_id)
);

CREATE INDEX idx_projects_tenant ON projects(tenant_id);

CREATE TABLE applications (
    id             UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    tenant_id      UUID NOT NULL REFERENCES tenants(id) ON DELETE RESTRICT,
    project_id     UUID NOT NULL,
    name           TEXT NOT NULL,
    repo_full_name TEXT,
    runtime        TEXT NOT NULL,
    domain         TEXT,
    created_at     TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at     TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    FOREIGN KEY (project_id, tenant_id) REFERENCES projects(id, tenant_id) ON DELETE CASCADE
);

CREATE INDEX idx_applications_tenant_project ON applications(tenant_id, project_id);

CREATE TABLE resources (
    id             UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    tenant_id      UUID NOT NULL REFERENCES tenants(id) ON DELETE RESTRICT,
    project_id     UUID NOT NULL,
    name           TEXT NOT NULL,
    resource_type  TEXT NOT NULL CHECK (resource_type IN ('lxc', 'vm')),
    vmid           INT UNIQUE,
    node           TEXT,
    template       TEXT NOT NULL,
    desired_state  TEXT NOT NULL,
    observed_state TEXT NOT NULL,
    tofu_state_key TEXT,
    ipv4_address   TEXT,
    domain         TEXT,
    created_by     UUID REFERENCES users(id) ON DELETE SET NULL,
    created_at     TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at     TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (id, tenant_id),
    FOREIGN KEY (project_id, tenant_id) REFERENCES projects(id, tenant_id) ON DELETE CASCADE
);

CREATE INDEX idx_resources_tenant_project ON resources(tenant_id, project_id);

CREATE TABLE resource_allocations (
    resource_id UUID PRIMARY KEY,
    tenant_id   UUID NOT NULL REFERENCES tenants(id) ON DELETE RESTRICT,
    project_id  UUID NOT NULL,
    cpu_cores   INT NOT NULL CHECK (cpu_cores > 0),
    memory_mib  BIGINT NOT NULL CHECK (memory_mib > 0),
    storage_gib BIGINT NOT NULL CHECK (storage_gib > 0),
    updated_at  TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    FOREIGN KEY (resource_id, tenant_id) REFERENCES resources(id, tenant_id) ON DELETE CASCADE,
    FOREIGN KEY (project_id, tenant_id) REFERENCES projects(id, tenant_id) ON DELETE CASCADE
);

CREATE INDEX idx_resource_allocations_tenant_project ON resource_allocations(tenant_id, project_id);

CREATE TABLE vmid_allocations (
    vmid          INT PRIMARY KEY CHECK (vmid >= 100),
    resource_type TEXT NOT NULL CHECK (resource_type IN ('lxc', 'vm')),
    tenant_id     UUID NOT NULL REFERENCES tenants(id) ON DELETE RESTRICT,
    resource_id   UUID UNIQUE REFERENCES resources(id) ON DELETE SET NULL,
    status        TEXT NOT NULL CHECK (status IN ('reserved', 'allocated', 'released')),
    allocated_at  TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE TABLE quota_policies (
    id                     UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    scope_type             TEXT NOT NULL CHECK (scope_type IN ('platform', 'tenant', 'user', 'project')),
    scope_id               UUID,
    tenant_id              UUID REFERENCES tenants(id) ON DELETE CASCADE,
    max_cpu_cores          INT NOT NULL CHECK (max_cpu_cores >= 0),
    max_memory_mib         BIGINT NOT NULL CHECK (max_memory_mib >= 0),
    max_storage_gib        BIGINT NOT NULL CHECK (max_storage_gib >= 0),
    max_vms                INT NOT NULL CHECK (max_vms >= 0),
    max_lxcs               INT NOT NULL CHECK (max_lxcs >= 0),
    max_applications       INT CHECK (max_applications IS NULL OR max_applications >= 0),
    warn_threshold_pct     INT NOT NULL DEFAULT 80 CHECK (warn_threshold_pct BETWEEN 1 AND 100),
    critical_threshold_pct INT NOT NULL DEFAULT 90 CHECK (critical_threshold_pct BETWEEN 1 AND 100),
    explicit_override      BOOLEAN NOT NULL DEFAULT FALSE,
    is_placeholder         BOOLEAN NOT NULL DEFAULT FALSE,
    note                   TEXT NOT NULL DEFAULT '',
    updated_by             UUID REFERENCES users(id) ON DELETE SET NULL,
    created_at             TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at             TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE NULLS NOT DISTINCT (scope_type, scope_id)
);

CREATE INDEX idx_quota_policies_tenant ON quota_policies(tenant_id);

CREATE TABLE quota_reservations (
    id               UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    tenant_id        UUID NOT NULL REFERENCES tenants(id) ON DELETE RESTRICT,
    project_id       UUID NOT NULL,
    user_id          UUID REFERENCES users(id) ON DELETE SET NULL,
    operation_key    TEXT NOT NULL UNIQUE,
    resource_type    TEXT NOT NULL CHECK (resource_type IN ('lxc', 'vm')),
    delta_cpu_cores  INT NOT NULL,
    delta_memory_mib BIGINT NOT NULL,
    delta_storage_gib BIGINT NOT NULL,
    delta_vms        INT NOT NULL DEFAULT 0,
    delta_lxcs       INT NOT NULL DEFAULT 0,
    status           TEXT NOT NULL CHECK (status IN ('active', 'committed', 'released')),
    expires_at       TIMESTAMPTZ NOT NULL,
    created_at       TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at       TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    FOREIGN KEY (project_id, tenant_id) REFERENCES projects(id, tenant_id) ON DELETE CASCADE
);

CREATE INDEX idx_quota_reservations_active ON quota_reservations(tenant_id, project_id, status, expires_at);

CREATE TABLE tasks (
    id              UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    tenant_id       UUID NOT NULL REFERENCES tenants(id) ON DELETE RESTRICT,
    project_id      UUID,
    requested_by    UUID REFERENCES users(id) ON DELETE SET NULL,
    task_type       TEXT NOT NULL,
    status          TEXT NOT NULL CHECK (status IN ('queued', 'running', 'succeeded', 'failed', 'cancelled')),
    idempotency_key TEXT NOT NULL,
    priority        INT NOT NULL DEFAULT 0,
    progress_pct    INT NOT NULL DEFAULT 0 CHECK (progress_pct BETWEEN 0 AND 100),
    attempts        INT NOT NULL DEFAULT 0,
    max_attempts    INT NOT NULL DEFAULT 3,
    payload         JSONB NOT NULL DEFAULT '{}'::jsonb,
    result          JSONB,
    error_message   TEXT,
    heartbeat_at    TIMESTAMPTZ,
    started_at      TIMESTAMPTZ,
    finished_at     TIMESTAMPTZ,
    created_at      TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at      TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (tenant_id, idempotency_key),
    FOREIGN KEY (project_id, tenant_id) REFERENCES projects(id, tenant_id) ON DELETE SET NULL
);

CREATE INDEX idx_tasks_tenant_created ON tasks(tenant_id, created_at DESC);
CREATE INDEX idx_tasks_status_heartbeat ON tasks(status, heartbeat_at);

CREATE TABLE task_events (
    id           BIGSERIAL PRIMARY KEY,
    task_id      UUID NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    tenant_id    UUID NOT NULL REFERENCES tenants(id) ON DELETE RESTRICT,
    status       TEXT NOT NULL,
    progress_pct INT NOT NULL CHECK (progress_pct BETWEEN 0 AND 100),
    message      TEXT NOT NULL,
    created_at   TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX idx_task_events_task_id ON task_events(task_id, id);

-- Delivery 4 placeholders per specification Section 12
CREATE TABLE github_installations (
    id              UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    tenant_id       UUID NOT NULL REFERENCES tenants(id) ON DELETE RESTRICT,
    installation_id BIGINT NOT NULL UNIQUE,
    account_login   TEXT NOT NULL,
    secret_ref      TEXT,
    created_at      TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at      TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE TABLE deployments (
    id              UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    tenant_id       UUID NOT NULL REFERENCES tenants(id) ON DELETE RESTRICT,
    application_id  UUID NOT NULL REFERENCES applications(id) ON DELETE CASCADE,
    commit_sha      TEXT NOT NULL,
    environment     TEXT NOT NULL,
    status          TEXT NOT NULL,
    logs_summary    TEXT,
    rollback_meta   JSONB,
    created_at      TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at      TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE TABLE approvals (
    id                 UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    tenant_id          UUID NOT NULL REFERENCES tenants(id) ON DELETE RESTRICT,
    project_id         UUID,
    requested_by_actor TEXT NOT NULL,
    action_name        TEXT NOT NULL,
    summary            TEXT NOT NULL,
    normalized_params  JSONB NOT NULL,
    status             TEXT NOT NULL CHECK (status IN ('pending', 'approved', 'rejected', 'expired')),
    decided_by         UUID REFERENCES users(id) ON DELETE SET NULL,
    expires_at         TIMESTAMPTZ NOT NULL,
    decided_at         TIMESTAMPTZ,
    created_at         TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    FOREIGN KEY (project_id, tenant_id) REFERENCES projects(id, tenant_id) ON DELETE SET NULL
);

CREATE INDEX idx_approvals_tenant_status ON approvals(tenant_id, status);

CREATE TABLE ai_conversations (
    id         UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    tenant_id  UUID NOT NULL REFERENCES tenants(id) ON DELETE RESTRICT,
    project_id UUID,
    user_id    UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    title      TEXT NOT NULL,
    provider   TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    FOREIGN KEY (project_id, tenant_id) REFERENCES projects(id, tenant_id) ON DELETE SET NULL
);

CREATE INDEX idx_ai_conversations_tenant_user ON ai_conversations(tenant_id, user_id, updated_at DESC);

CREATE TABLE ai_messages (
    id              UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    conversation_id UUID NOT NULL REFERENCES ai_conversations(id) ON DELETE CASCADE,
    role            TEXT NOT NULL CHECK (role IN ('system', 'user', 'assistant', 'tool')),
    content         TEXT NOT NULL,
    model           TEXT,
    created_at      TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX idx_ai_messages_conv ON ai_messages(conversation_id, created_at);

CREATE TABLE ai_tool_calls (
    id              UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    conversation_id UUID NOT NULL REFERENCES ai_conversations(id) ON DELETE CASCADE,
    tenant_id       UUID NOT NULL REFERENCES tenants(id) ON DELETE RESTRICT,
    tool_name       TEXT NOT NULL,
    normalized_args JSONB NOT NULL,
    risk_level      TEXT NOT NULL,
    policy_decision TEXT NOT NULL,
    result_summary  JSONB,
    created_at      TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX idx_ai_tool_calls_conv ON ai_tool_calls(conversation_id, created_at);

CREATE TABLE audit_events (
    id              UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    tenant_id       UUID REFERENCES tenants(id) ON DELETE RESTRICT,
    project_id      UUID,
    resource_id     UUID,
    task_id         UUID,
    approval_id     UUID,
    actor_kind      TEXT NOT NULL CHECK (actor_kind IN ('user', 'ai_agent', 'system')),
    actor_id        TEXT NOT NULL,
    action          TEXT NOT NULL,
    policy_decision TEXT NOT NULL,
    correlation_id  TEXT NOT NULL,
    payload         JSONB NOT NULL DEFAULT '{}'::jsonb,
    outcome         TEXT NOT NULL,
    created_at      TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX idx_audit_events_tenant_created ON audit_events(tenant_id, created_at DESC);
CREATE INDEX idx_audit_events_task_id ON audit_events(task_id);

-- Enforce append-only semantics at database level
CREATE OR REPLACE FUNCTION prevent_audit_events_mutation()
RETURNS TRIGGER AS $$
BEGIN
    RAISE EXCEPTION 'audit_events table is append-only';
END;
$$ LANGUAGE plpgsql;

CREATE TRIGGER trg_audit_events_append_only
BEFORE UPDATE OR DELETE ON audit_events
FOR EACH ROW
EXECUTE FUNCTION prevent_audit_events_mutation();
