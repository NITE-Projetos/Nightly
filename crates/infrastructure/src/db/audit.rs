use nightly_domain::AuditEventRecord;
use nightly_observability::redact_json_value;
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::error::InfraError;

#[derive(Debug, Clone)]
pub struct NewAuditEvent<'a> {
    pub tenant_id: Option<Uuid>,
    pub project_id: Option<Uuid>,
    pub resource_id: Option<Uuid>,
    pub task_id: Option<Uuid>,
    pub approval_id: Option<Uuid>,
    pub actor_kind: &'a str,
    pub actor_id: &'a str,
    pub action: &'a str,
    pub policy_decision: &'a str,
    pub correlation_id: &'a str,
    pub payload: serde_json::Value,
    pub outcome: &'a str,
}

pub async fn record_audit_event(
    pool: &PgPool,
    event: NewAuditEvent<'_>,
) -> Result<Uuid, InfraError> {
    let sanitized_payload = redact_json_value(&event.payload);
    let row = sqlx::query(
        r#"
        INSERT INTO audit_events (
            tenant_id, project_id, resource_id, task_id, approval_id,
            actor_kind, actor_id, action, policy_decision, correlation_id,
            payload, outcome
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)
        RETURNING id
        "#,
    )
    .bind(event.tenant_id)
    .bind(event.project_id)
    .bind(event.resource_id)
    .bind(event.task_id)
    .bind(event.approval_id)
    .bind(event.actor_kind)
    .bind(event.actor_id)
    .bind(event.action)
    .bind(event.policy_decision)
    .bind(event.correlation_id)
    .bind(sanitized_payload)
    .bind(event.outcome)
    .fetch_one(pool)
    .await?;

    Ok(row.get("id"))
}

pub async fn list_audit_events(
    pool: &PgPool,
    tenant_id: Uuid,
    project_ids: Option<Vec<Uuid>>,
    limit: i64,
) -> Result<Vec<AuditEventRecord>, InfraError> {
    let rows = sqlx::query(
        r#"
        SELECT
            id, tenant_id, project_id, resource_id, task_id, approval_id,
            actor_kind, actor_id, action, policy_decision, correlation_id,
            payload, outcome, created_at
        FROM audit_events
        WHERE tenant_id = $1 AND ($3::uuid[] IS NULL OR project_id=ANY($3))
        ORDER BY created_at DESC
        LIMIT $2
        "#,
    )
    .bind(tenant_id)
    .bind(limit.clamp(1, 200))
    .bind(project_ids)
    .fetch_all(pool)
    .await?;

    Ok(rows
        .into_iter()
        .map(|row| AuditEventRecord {
            id: row.get("id"),
            tenant_id: row.get("tenant_id"),
            project_id: row.get("project_id"),
            resource_id: row.get("resource_id"),
            task_id: row.get("task_id"),
            approval_id: row.get("approval_id"),
            actor_kind: row.get("actor_kind"),
            actor_id: row.get("actor_id"),
            action: row.get("action"),
            policy_decision: row.get("policy_decision"),
            correlation_id: row.get("correlation_id"),
            payload: row.get("payload"),
            outcome: row.get("outcome"),
            created_at: row.get("created_at"),
        })
        .collect())
}
