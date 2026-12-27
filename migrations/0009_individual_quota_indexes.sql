CREATE INDEX idx_resources_tenant_creator ON resources(tenant_id, created_by);
CREATE INDEX idx_quota_reservations_tenant_user_active
    ON quota_reservations(tenant_id, user_id, status, expires_at);
