-- Keep existing approved work charged until the worker commits or releases its reservation.
UPDATE quota_reservations q
SET expires_at = 'infinity'
FROM approvals a
WHERE a.reservation_id = q.id AND a.tenant_id = q.tenant_id
  AND a.status = 'approved' AND q.status = 'active';

-- Previously generated resize plans may include changes to guest access or power.
UPDATE approvals
SET plan_output = NULL, plan_task_id = NULL
WHERE status = 'pending' AND action_name = 'resize_resource';
