-- Previous releases saved only rendered plan text. Require fresh plans so every
-- future approval can apply the exact reviewed OpenTofu plan artifact.
UPDATE approvals
SET plan_output = NULL
WHERE status = 'pending'
  AND action_name IN ('create_lxc', 'create_vm', 'resize_resource', 'delete_resource');
