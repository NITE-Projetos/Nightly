-- Existing grants remain project-scoped; global access requires new browser consent.
ALTER TABLE mcp_pair_requests DROP CONSTRAINT mcp_pair_requests_scope_check;
ALTER TABLE mcp_pair_requests ADD CONSTRAINT mcp_pair_requests_scope_check
    CHECK (scope IN ('read','propose','cluster_read','cluster_propose'));
ALTER TABLE mcp_pair_grants DROP CONSTRAINT mcp_pair_grants_scope_check;
ALTER TABLE mcp_pair_grants ADD CONSTRAINT mcp_pair_grants_scope_check
    CHECK (scope IN ('read','propose','cluster_read','cluster_propose'));
