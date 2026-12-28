-- Existing manual credentials remain read-only. Proposal access requires
-- explicit issuance/replacement from an authenticated browser session.
ALTER TABLE mcp_read_tokens ADD COLUMN scope TEXT NOT NULL DEFAULT 'read'
    CHECK (scope IN ('read', 'propose'));
