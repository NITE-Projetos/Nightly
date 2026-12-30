-- Separate one-time pairing requests and independently revocable MCP grants.
-- Neither the browser verification code, device secret nor bearer token is stored raw.
CREATE TABLE mcp_pair_requests (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    browser_hash TEXT NOT NULL UNIQUE,
    device_hash TEXT NOT NULL UNIQUE,
    client_name TEXT NOT NULL,
    scope TEXT NOT NULL CHECK (scope IN ('read','propose')),
    user_id UUID REFERENCES users(id) ON DELETE CASCADE,
    tenant_id UUID REFERENCES tenants(id) ON DELETE CASCADE,
    session_id UUID REFERENCES sessions(id) ON DELETE CASCADE,
    approved_at TIMESTAMPTZ,
    last_polled_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    expires_at TIMESTAMPTZ NOT NULL,
    CHECK ((approved_at IS NULL AND user_id IS NULL AND tenant_id IS NULL AND session_id IS NULL)
        OR (approved_at IS NOT NULL AND user_id IS NOT NULL AND tenant_id IS NOT NULL AND session_id IS NOT NULL))
);
CREATE INDEX mcp_pair_requests_expiry_idx ON mcp_pair_requests(expires_at);

CREATE TABLE mcp_pair_grants (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    tenant_id UUID NOT NULL REFERENCES tenants(id) ON DELETE CASCADE,
    user_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    client_name TEXT NOT NULL,
    scope TEXT NOT NULL CHECK (scope IN ('read','propose')),
    token_hash TEXT NOT NULL UNIQUE,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    expires_at TIMESTAMPTZ NOT NULL
);
CREATE INDEX mcp_pair_grants_user_idx ON mcp_pair_grants(tenant_id,user_id);
CREATE INDEX mcp_pair_grants_expiry_idx ON mcp_pair_grants(expires_at);
