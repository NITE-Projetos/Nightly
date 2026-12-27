-- Keep the existing platform administrators; migrate every narrower legacy role
-- to the common user role before narrowing the database constraint.
ALTER TABLE tenant_memberships DROP CONSTRAINT tenant_memberships_role_check;

UPDATE tenant_memberships
SET role = CASE WHEN role = 'platform_admin' THEN 'admin' ELSE 'user' END;

ALTER TABLE tenant_memberships
    ADD CONSTRAINT tenant_memberships_role_check CHECK (role IN ('admin', 'user'));
