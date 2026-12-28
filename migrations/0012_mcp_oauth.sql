CREATE TABLE mcp_oauth_flows (
    token_hash TEXT PRIMARY KEY,
    kind TEXT NOT NULL CHECK (kind IN ('login','consent','code')),
    request JSONB NOT NULL,
    user_id UUID REFERENCES users(id) ON DELETE CASCADE,
    tenant_id UUID REFERENCES tenants(id) ON DELETE CASCADE,
    browser_hash TEXT,
    entra_nonce TEXT,
    entra_verifier TEXT,
    expires_at TIMESTAMPTZ NOT NULL
);
CREATE INDEX mcp_oauth_flows_expiry_idx ON mcp_oauth_flows(expires_at);

CREATE TABLE mcp_oauth_grants (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    user_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    tenant_id UUID NOT NULL REFERENCES tenants(id) ON DELETE CASCADE,
    client_id TEXT NOT NULL,
    resource TEXT NOT NULL,
    scope TEXT NOT NULL CHECK (scope IN ('mcp:read','mcp:read offline_access')),
    access_hash TEXT NOT NULL UNIQUE,
    refresh_hash TEXT UNIQUE,
    access_expires_at TIMESTAMPTZ NOT NULL,
    expires_at TIMESTAMPTZ NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
CREATE INDEX mcp_oauth_grants_user_idx ON mcp_oauth_grants(tenant_id,user_id);
CREATE INDEX mcp_oauth_grants_expiry_idx ON mcp_oauth_grants(expires_at);
-- Retain spent refresh digests until grant expiry to detect reuse and revoke the family.
CREATE TABLE mcp_oauth_spent_refresh (
    token_hash TEXT PRIMARY KEY,
    grant_id UUID NOT NULL REFERENCES mcp_oauth_grants(id) ON DELETE CASCADE
);
