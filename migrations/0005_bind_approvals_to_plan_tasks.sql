ALTER TABLE approvals ADD COLUMN plan_task_id UUID REFERENCES tasks(id);

UPDATE approvals
SET plan_output = NULL
WHERE status = 'pending'
  AND action_name IN ('create_lxc', 'create_vm', 'resize_resource', 'delete_resource');
