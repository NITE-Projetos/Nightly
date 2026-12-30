use nightly_domain::{ApprovalRecord, DomainError, TaskRecord};
use nightly_observability::redact_secrets;
use sqlx::{PgPool, Row, postgres::PgRow};
use uuid::Uuid;

use crate::db::tasks::{insert_task_in_tx, map_task_row};
use crate::error::InfraError;

pub fn map_approval_row(row: PgRow) -> ApprovalRecord {
    ApprovalRecord {
        id: row.get("id"),
        tenant_id: row.get("tenant_id"),
        project_id: row.get("project_id"),
        resource_id: row.get("resource_id"),
        reservation_id: row.get("reservation_id"),
        requested_by_actor: row.get("requested_by_actor"),
        action_name: row.get("action_name"),
        risk_level: row.get("risk_level"),
        summary: row.get("summary"),
        normalized_params: row.get("normalized_params"),
        plan_task_id: row.get("plan_task_id"),
        plan_output: row.get("plan_output"),
        decision_note: row.get("decision_note"),
        status: row.get("status"),
        decided_by: row.get("decided_by"),
        expires_at: row.get("expires_at"),
        decided_at: row.get("decided_at"),
        created_at: row.get("created_at"),
    }
}

pub async fn list_approvals(
    pool: &PgPool,
    tenant_id: Uuid,
    project_ids: Option<Vec<Uuid>>,
    status_filter: Option<&str>,
) -> Result<Vec<ApprovalRecord>, InfraError> {
    let rows = sqlx::query(
        "SELECT * FROM approvals WHERE tenant_id=$1
         AND ($2::uuid[] IS NULL OR project_id=ANY($2))
         AND ($3::text IS NULL OR status=$3)
         ORDER BY CASE WHEN status='pending' THEN 0 ELSE 1 END, created_at DESC LIMIT 100",
    )
    .bind(tenant_id)
    .bind(project_ids)
    .bind(status_filter)
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().map(map_approval_row).collect())
}

pub async fn get_approval(
    pool: &PgPool,
    tenant_id: Uuid,
    approval_id: Uuid,
) -> Result<Option<ApprovalRecord>, InfraError> {
    let row = sqlx::query("SELECT * FROM approvals WHERE tenant_id = $1 AND id = $2")
        .bind(tenant_id)
        .bind(approval_id)
        .fetch_optional(pool)
        .await?;
    Ok(row.map(map_approval_row))
}

pub async fn save_approval_plan_output(
    pool: &PgPool,
    tenant_id: Uuid,
    approval_id: Uuid,
    plan_task_id: Uuid,
    plan_output: &str,
) -> Result<(), InfraError> {
    let updated = sqlx::query(
        r#"
        UPDATE approvals SET plan_output = $4
        WHERE id = $1 AND tenant_id = $2 AND plan_task_id = $3
          AND status = 'pending' AND plan_output IS NULL
        "#,
    )
    .bind(approval_id)
    .bind(tenant_id)
    .bind(plan_task_id)
    .bind(redact_secrets(plan_output))
    .execute(pool)
    .await?;
    if updated.rows_affected() == 0 {
        return Err(DomainError::Conflict(
            "esta tarefa não corresponde ao plano pendente de revisão".to_string(),
        )
        .into());
    }
    Ok(())
}

pub async fn create_plan_task(
    pool: &PgPool,
    tenant_id: Uuid,
    approval_id: Uuid,
    requested_by: Uuid,
) -> Result<TaskRecord, InfraError> {
    let mut tx = pool.begin().await?;
    let approval = sqlx::query(
        "SELECT project_id, status, action_name FROM approvals WHERE id = $1 AND tenant_id = $2 FOR UPDATE",
    )
    .bind(approval_id)
    .bind(tenant_id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| DomainError::NotFound("aprovação não encontrada".to_string()))?;

    let status: String = approval.get("status");
    if super::external_guests::is_external_action(&approval.get::<String, _>("action_name")) {
        return Err(DomainError::Conflict(
            "operação externa de energia não utiliza plano OpenTofu".into(),
        )
        .into());
    }
    if status != "pending" {
        return Err(DomainError::Conflict(format!(
            "apenas aprovações pendentes podem gerar plan (status atual: {status})"
        ))
        .into());
    }
    let project_id: Option<Uuid> = approval.get("project_id");
    let key = format!("approval-plan-{approval_id}-{}", Uuid::new_v4());
    let row = insert_task_in_tx(
        &mut tx,
        tenant_id,
        project_id,
        Some(requested_by),
        "generate_approval_plan",
        &key,
        &serde_json::json!({ "approval_id": approval_id }),
    )
    .await?;
    let task = map_task_row(row);
    sqlx::query(
        "UPDATE approvals SET plan_output = NULL, plan_task_id = $3 WHERE id = $1 AND tenant_id = $2",
    )
    .bind(approval_id)
    .bind(tenant_id)
    .bind(task.id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(task)
}

pub async fn approve_approval_and_create_task(
    pool: &PgPool,
    tenant_id: Uuid,
    approval_id: Uuid,
    decided_by: Uuid,
    decision_note: Option<&str>,
    reviewed_plan_task_id: Option<Uuid>,
) -> Result<(ApprovalRecord, TaskRecord), InfraError> {
    let mut tx = pool.begin().await?;

    super::quotas::lock_quota_tenant(&mut tx, tenant_id).await?;
    let row = sqlx::query(
        r#"
        SELECT * FROM approvals
        WHERE id = $1 AND tenant_id = $2
        FOR UPDATE
        "#,
    )
    .bind(approval_id)
    .bind(tenant_id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| DomainError::NotFound("aprovação não encontrada".to_string()))?;

    let current = map_approval_row(row);
    if super::external_guests::is_external_action(&current.action_name)
        && !super::external_guests::active_nite_admin(pool, tenant_id, decided_by).await?
    {
        return Err(
            DomainError::Forbidden("aprovação externa exige administrador NITE".into()).into(),
        );
    }
    if current.status != "pending" {
        return Err(DomainError::Conflict(format!(
            "aprovação já está em estado '{}'",
            current.status
        ))
        .into());
    }
    if current.expires_at < chrono::Utc::now() {
        sqlx::query("UPDATE approvals SET status = 'expired' WHERE id = $1")
            .bind(approval_id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        return Err(DomainError::Conflict("aprovação expirada".to_string()).into());
    }
    if matches!(
        current.action_name.as_str(),
        "create_lxc" | "create_vm" | "resize_resource" | "delete_resource"
    ) {
        if current.plan_task_id.is_none()
            || current
                .plan_output
                .as_deref()
                .is_none_or(|plan| plan.trim().is_empty())
        {
            return Err(DomainError::Conflict(
                "gere e aguarde a conclusão do plano OpenTofu antes de aprovar esta ação"
                    .to_string(),
            )
            .into());
        }
        if current.plan_task_id != reviewed_plan_task_id {
            return Err(DomainError::Conflict(
                "revise o plano OpenTofu atual antes de aprovar esta ação".to_string(),
            )
            .into());
        }
    }

    // Admission already charged this reservation. Keep it charged while the approved job waits or runs.
    if let Some(reservation_id) = current.reservation_id {
        let retained = sqlx::query(
            "UPDATE quota_reservations SET expires_at = 'infinity' WHERE id = $1 AND tenant_id = $2 AND status = 'active' AND expires_at > clock_timestamp()"
        ).bind(reservation_id).bind(tenant_id).execute(&mut *tx).await?;
        if retained.rows_affected() != 1 {
            return Err(DomainError::Conflict(
                "reserva de cota indisponível; refaça a proposta".into(),
            )
            .into());
        }
    }

    let updated_row = sqlx::query(
        r#"
        UPDATE approvals
        SET status = 'approved',
            decided_by = $3,
            decision_note = $4,
            decided_at = NOW()
        WHERE id = $1 AND tenant_id = $2
        RETURNING *
        "#,
    )
    .bind(approval_id)
    .bind(tenant_id)
    .bind(decided_by)
    .bind(decision_note)
    .fetch_one(&mut *tx)
    .await?;

    let key = format!("approval-exec-{approval_id}");
    let task_row = insert_task_in_tx(
        &mut tx,
        tenant_id,
        current.project_id,
        Some(decided_by),
        "execute_approved_action",
        &key,
        &serde_json::json!({
            "approval_id": approval_id,
            "action_name": current.action_name,
            "resource_id": current.resource_id,
        }),
    )
    .await?;

    tx.commit().await?;
    Ok((map_approval_row(updated_row), map_task_row(task_row)))
}

pub async fn reject_approval(
    pool: &PgPool,
    tenant_id: Uuid,
    approval_id: Uuid,
    decided_by: Uuid,
    decision_note: Option<&str>,
) -> Result<ApprovalRecord, InfraError> {
    let mut tx = pool.begin().await?;

    let row = sqlx::query("SELECT * FROM approvals WHERE id = $1 AND tenant_id = $2 FOR UPDATE")
        .bind(approval_id)
        .bind(tenant_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| DomainError::NotFound("aprovação não encontrada".to_string()))?;

    let current = map_approval_row(row);
    if current.status != "pending" {
        return Err(DomainError::Conflict(format!(
            "aprovação já está em estado '{}'",
            current.status
        ))
        .into());
    }

    let updated_row = sqlx::query(
        r#"
        UPDATE approvals
        SET status = 'rejected',
            decided_by = $3,
            decision_note = $4,
            decided_at = NOW()
        WHERE id = $1 AND tenant_id = $2
        RETURNING *
        "#,
    )
    .bind(approval_id)
    .bind(tenant_id)
    .bind(decided_by)
    .bind(decision_note)
    .fetch_one(&mut *tx)
    .await?;

    if let Some(reservation_id) = current.reservation_id {
        sqlx::query(
            "UPDATE quota_reservations SET status = 'released', updated_at = NOW() WHERE id = $1 AND tenant_id = $2 AND status = 'active'",
        )
        .bind(reservation_id)
        .bind(tenant_id)
        .execute(&mut *tx)
        .await?;
    }

    if matches!(current.action_name.as_str(), "create_lxc" | "create_vm")
        && let Some(resource_id) = current.resource_id
    {
        let res_row = sqlx::query(
            "SELECT vmid, observed_state FROM resources WHERE id = $1 AND tenant_id = $2 FOR UPDATE",
        )
        .bind(resource_id)
        .bind(tenant_id)
        .fetch_optional(&mut *tx)
        .await?;

        if let Some(r) = res_row {
            let observed: String = r.get("observed_state");
            if observed == "pending_approval" {
                let vmid: Option<i32> = r.get("vmid");
                sqlx::query(
                    "UPDATE resources SET desired_state = 'cancelled', observed_state = 'cancelled', updated_at = NOW() WHERE id = $1 AND tenant_id = $2",
                )
                .bind(resource_id)
                .bind(tenant_id)
                .execute(&mut *tx)
                .await?;
                sqlx::query(
                    "DELETE FROM resource_allocations WHERE resource_id = $1 AND tenant_id = $2",
                )
                .bind(resource_id)
                .bind(tenant_id)
                .execute(&mut *tx)
                .await?;
                if let Some(id) = vmid {
                    sqlx::query("UPDATE vmid_allocations SET status = 'released' WHERE vmid = $1")
                        .bind(id)
                        .execute(&mut *tx)
                        .await?;
                }
            }
        }
    }

    tx.commit().await?;
    Ok(map_approval_row(updated_row))
}
