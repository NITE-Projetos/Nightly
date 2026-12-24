use chrono::{DateTime, Utc};
use nightly_observability::{redact_json_value, redact_secrets};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::error::InfraError;

#[derive(Debug, Clone)]
pub struct AiConversationRow {
    pub id: Uuid,
    pub title: String,
    pub provider: String,
    pub updated_at: DateTime<Utc>,
}

pub async fn ensure_conversation(
    pool: &PgPool,
    conversation_id: Option<Uuid>,
    tenant_id: Uuid,
    project_id: Option<Uuid>,
    user_id: Uuid,
    title: &str,
    provider: &str,
) -> Result<Uuid, InfraError> {
    if let Some(id) = conversation_id {
        let existing = sqlx::query(
            r#"
            SELECT id FROM ai_conversations
            WHERE id = $1 AND tenant_id = $2 AND user_id = $3
            "#,
        )
        .bind(id)
        .bind(tenant_id)
        .bind(user_id)
        .fetch_optional(pool)
        .await?;

        if let Some(row) = existing {
            sqlx::query(
                "UPDATE ai_conversations SET updated_at = NOW(), provider = $2 WHERE id = $1",
            )
            .bind(id)
            .bind(provider)
            .execute(pool)
            .await?;
            return Ok(row.get("id"));
        }
    }

    let trimmed_title: String = title.chars().take(80).collect();
    let row = sqlx::query(
        r#"
        INSERT INTO ai_conversations (tenant_id, project_id, user_id, title, provider)
        VALUES ($1, $2, $3, $4, $5)
        RETURNING id
        "#,
    )
    .bind(tenant_id)
    .bind(project_id)
    .bind(user_id)
    .bind(trimmed_title)
    .bind(provider)
    .fetch_one(pool)
    .await?;

    Ok(row.get("id"))
}

pub async fn append_message(
    pool: &PgPool,
    conversation_id: Uuid,
    role: &str,
    content: &str,
    model: Option<&str>,
) -> Result<(), InfraError> {
    sqlx::query(
        r#"
        INSERT INTO ai_messages (conversation_id, role, content, model)
        VALUES ($1, $2, $3, $4)
        "#,
    )
    .bind(conversation_id)
    .bind(role)
    .bind(redact_secrets(content))
    .bind(model)
    .execute(pool)
    .await?;
    Ok(())
}

#[derive(Debug, Clone)]
pub struct NewToolCall<'a> {
    pub conversation_id: Uuid,
    pub tenant_id: Uuid,
    pub tool_name: &'a str,
    pub normalized_args: &'a serde_json::Value,
    pub risk_level: &'a str,
    pub policy_decision: &'a str,
    pub result_summary: &'a serde_json::Value,
}

pub async fn record_tool_call(pool: &PgPool, call: NewToolCall<'_>) -> Result<(), InfraError> {
    sqlx::query(
        r#"
        INSERT INTO ai_tool_calls (
            conversation_id, tenant_id, tool_name, normalized_args,
            risk_level, policy_decision, result_summary
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7)
        "#,
    )
    .bind(call.conversation_id)
    .bind(call.tenant_id)
    .bind(call.tool_name)
    .bind(redact_json_value(call.normalized_args))
    .bind(call.risk_level)
    .bind(call.policy_decision)
    .bind(redact_json_value(call.result_summary))
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn list_conversations(
    pool: &PgPool,
    tenant_id: Uuid,
    user_id: Uuid,
) -> Result<Vec<AiConversationRow>, InfraError> {
    let rows = sqlx::query(
        r#"
        SELECT id, title, provider, updated_at
        FROM ai_conversations
        WHERE tenant_id = $1 AND user_id = $2
        ORDER BY updated_at DESC
        LIMIT 50
        "#,
    )
    .bind(tenant_id)
    .bind(user_id)
    .fetch_all(pool)
    .await?;

    Ok(rows
        .into_iter()
        .map(|row| AiConversationRow {
            id: row.get("id"),
            title: row.get("title"),
            provider: row.get("provider"),
            updated_at: row.get("updated_at"),
        })
        .collect())
}
