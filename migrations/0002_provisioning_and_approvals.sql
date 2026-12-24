-- Nightly — Delivery 2: Provisioning metadata and mandatory human approval linkage.

ALTER TABLE resources
    ADD COLUMN IF NOT EXISTS storage_pool TEXT NOT NULL DEFAULT 'local-zfs',
    ADD COLUMN IF NOT EXISTS bridge TEXT NOT NULL DEFAULT 'vmbr0',
    ADD COLUMN IF NOT EXISTS os_type TEXT NOT NULL DEFAULT 'debian',
    ADD COLUMN IF NOT EXISTS last_error TEXT;

ALTER TABLE approvals
    ADD COLUMN IF NOT EXISTS resource_id UUID REFERENCES resources(id) ON DELETE SET NULL,
    ADD COLUMN IF NOT EXISTS reservation_id UUID REFERENCES quota_reservations(id) ON DELETE SET NULL,
    ADD COLUMN IF NOT EXISTS risk_level TEXT NOT NULL DEFAULT 'moderate',
    ADD COLUMN IF NOT EXISTS plan_output TEXT,
    ADD COLUMN IF NOT EXISTS decision_note TEXT;

CREATE INDEX IF NOT EXISTS idx_approvals_resource ON approvals(resource_id);
CREATE INDEX IF NOT EXISTS idx_resources_tenant_state ON resources(tenant_id, observed_state);

CREATE TABLE IF NOT EXISTS tofu_state_versions (
    id          BIGSERIAL PRIMARY KEY,
    tenant_id   UUID NOT NULL REFERENCES tenants(id) ON DELETE RESTRICT,
    resource_id UUID NOT NULL REFERENCES resources(id) ON DELETE CASCADE,
    workspace   TEXT NOT NULL,
    action      TEXT NOT NULL,
    state_json  JSONB NOT NULL,
    created_at  TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX IF NOT EXISTS idx_tofu_state_versions_res ON tofu_state_versions(resource_id, id DESC);
