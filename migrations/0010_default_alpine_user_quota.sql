-- Give existing tenant members the same small default allowance used for
-- newly admitted users. Explicit administrator policies remain untouched.
INSERT INTO quota_policies (
    scope_type, scope_id, tenant_id,
    max_cpu_cores, max_memory_mib, max_storage_gib,
    max_vms, max_lxcs, max_applications,
    explicit_override, is_placeholder, note
)
SELECT
    'user', m.user_id, m.tenant_id,
    1, 512, 4,
    0, 1, 0,
    FALSE, FALSE, 'Cota inicial para um LXC Alpine mínimo'
FROM tenant_memberships m
ON CONFLICT (scope_type, scope_id) DO NOTHING;
