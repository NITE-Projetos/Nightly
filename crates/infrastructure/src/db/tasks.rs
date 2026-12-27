use nightly_domain::{TaskEventRecord, TaskRecord};
use nightly_observability::redact_secrets;
use sqlx::{PgPool, Postgres, Row, Transaction, postgres::PgRow};
use uuid::Uuid;

use crate::error::InfraError;

pub fn map_task_row(row: PgRow) -> TaskRecord {
    TaskRecord {
        id: row.get("id"),
        tenant_id: row.get("tenant_id"),
        project_id: row.get("project_id"),
        requested_by: row.get("requested_by"),
        task_type: row.get("task_type"),
        status: row.get("status"),
        idempotency_key: row.get("idempotency_key"),
        priority: row.get("priority"),
        progress_pct: row.get("progress_pct"),
        attempts: row.get("attempts"),
        max_attempts: row.get("max_attempts"),
        payload: row.get("payload"),
        result: row.get("result"),
        error_message: row.get("error_message"),
        heartbeat_at: row.get("heartbeat_at"),
        started_at: row.get("started_at"),
        finished_at: row.get("finished_at"),
        created_at: row.get("created_at"),
        updated_at: row.get("updated_at"),
    }
}

pub async fn insert_task_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    tenant_id: Uuid,
    project_id: Option<Uuid>,
    requested_by: Option<Uuid>,
    task_type: &str,
    idempotency_key: &str,
    payload: &serde_json::Value,
) -> Result<PgRow, InfraError> {
    let row = sqlx::query(
        r#"
        INSERT INTO tasks (
            tenant_id, project_id, requested_by, task_type, status,
            idempotency_key, progress_pct, payload
        )
        VALUES ($1, $2, $3, $4, 'queued', $5, 0, $6)
        RETURNING *
        "#,
    )
    .bind(tenant_id)
    .bind(project_id)
    .bind(requested_by)
    .bind(task_type)
    .bind(idempotency_key)
    .bind(payload)
    .fetch_one(&mut **tx)
    .await?;

    let task_id: Uuid = row.get("id");
    sqlx::query(
        r#"
        INSERT INTO task_events (task_id, tenant_id, status, progress_pct, message)
        VALUES ($1, $2, 'queued', 0, 'Tarefa enfileirada.')
        "#,
    )
    .bind(task_id)
    .bind(tenant_id)
    .execute(&mut **tx)
    .await?;

    Ok(row)
}

pub async fn create_task(
    pool: &PgPool,
    tenant_id: Uuid,
    project_id: Option<Uuid>,
    requested_by: Option<Uuid>,
    task_type: &str,
    idempotency_key: &str,
    payload: &serde_json::Value,
) -> Result<TaskRecord, InfraError> {
    let mut tx = pool.begin().await?;
    let row = insert_task_in_tx(
        &mut tx,
        tenant_id,
        project_id,
        requested_by,
        task_type,
        idempotency_key,
        payload,
    )
    .await?;
    tx.commit().await?;
    Ok(map_task_row(row))
}

pub async fn list_tasks(
    pool: &PgPool,
    tenant_id: Uuid,
    project_ids: Option<Vec<Uuid>>,
    limit: i64,
) -> Result<Vec<TaskRecord>, InfraError> {
    let rows = sqlx::query(
        r#"
        SELECT * FROM tasks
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

    Ok(rows.into_iter().map(map_task_row).collect())
}

pub async fn get_task(
    pool: &PgPool,
    tenant_id: Uuid,
    task_id: Uuid,
) -> Result<Option<TaskRecord>, InfraError> {
    let row = sqlx::query("SELECT * FROM tasks WHERE tenant_id = $1 AND id = $2")
        .bind(tenant_id)
        .bind(task_id)
        .fetch_optional(pool)
        .await?;
    Ok(row.map(map_task_row))
}

pub async fn list_task_events(
    pool: &PgPool,
    tenant_id: Uuid,
    task_id: Uuid,
    after_id: i64,
) -> Result<Vec<TaskEventRecord>, InfraError> {
    let rows = sqlx::query(
        r#"
        SELECT id, task_id, tenant_id, status, progress_pct, message, created_at
        FROM task_events
        WHERE tenant_id = $1 AND task_id = $2 AND id > $3
        ORDER BY id ASC
        "#,
    )
    .bind(tenant_id)
    .bind(task_id)
    .bind(after_id)
    .fetch_all(pool)
    .await?;

    Ok(rows
        .into_iter()
        .map(|row| TaskEventRecord {
            id: row.get("id"),
            task_id: row.get("task_id"),
            tenant_id: row.get("tenant_id"),
            status: row.get("status"),
            progress_pct: row.get("progress_pct"),
            message: row.get("message"),
            created_at: row.get("created_at"),
        })
        .collect())
}

pub async fn mark_task_running(
    pool: &PgPool,
    task_id: Uuid,
    tenant_id: Uuid,
    progress_pct: i32,
    message: &str,
) -> Result<(), InfraError> {
    let mut tx = pool.begin().await?;
    sqlx::query(
        r#"
        UPDATE tasks
        SET status = 'running',
            progress_pct = $2,
            attempts = attempts + 1,
            started_at = COALESCE(started_at, NOW()),
            heartbeat_at = NOW(),
            updated_at = NOW()
        WHERE id = $1 AND tenant_id = $3
        "#,
    )
    .bind(task_id)
    .bind(progress_pct.clamp(0, 100))
    .bind(tenant_id)
    .execute(&mut *tx)
    .await?;

    sqlx::query(
        r#"
        INSERT INTO task_events (task_id, tenant_id, status, progress_pct, message)
        VALUES ($1, $2, 'running', $3, $4)
        "#,
    )
    .bind(task_id)
    .bind(tenant_id)
    .bind(progress_pct.clamp(0, 100))
    .bind(redact_secrets(message))
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

pub async fn append_task_progress(
    pool: &PgPool,
    task_id: Uuid,
    tenant_id: Uuid,
    progress_pct: i32,
    message: &str,
) -> Result<(), InfraError> {
    let mut tx = pool.begin().await?;
    sqlx::query(
        r#"
        UPDATE tasks
        SET progress_pct = $2,
            heartbeat_at = NOW(),
            updated_at = NOW()
        WHERE id = $1 AND tenant_id = $3
        "#,
    )
    .bind(task_id)
    .bind(progress_pct.clamp(0, 100))
    .bind(tenant_id)
    .execute(&mut *tx)
    .await?;

    sqlx::query(
        r#"
        INSERT INTO task_events (task_id, tenant_id, status, progress_pct, message)
        VALUES ($1, $2, 'running', $3, $4)
        "#,
    )
    .bind(task_id)
    .bind(tenant_id)
    .bind(progress_pct.clamp(0, 100))
    .bind(redact_secrets(message))
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

pub async fn mark_task_succeeded(
    pool: &PgPool,
    task_id: Uuid,
    tenant_id: Uuid,
    result: &serde_json::Value,
    message: &str,
) -> Result<(), InfraError> {
    let mut tx = pool.begin().await?;
    sqlx::query(
        r#"
        UPDATE tasks
        SET status = 'succeeded',
            progress_pct = 100,
            result = $2,
            error_message = NULL,
            finished_at = NOW(),
            heartbeat_at = NOW(),
            updated_at = NOW()
        WHERE id = $1 AND tenant_id = $3
        "#,
    )
    .bind(task_id)
    .bind(result)
    .bind(tenant_id)
    .execute(&mut *tx)
    .await?;

    sqlx::query(
        r#"
        INSERT INTO task_events (task_id, tenant_id, status, progress_pct, message)
        VALUES ($1, $2, 'succeeded', 100, $3)
        "#,
    )
    .bind(task_id)
    .bind(tenant_id)
    .bind(redact_secrets(message))
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

pub async fn save_task_checkpoint(
    pool: &PgPool,
    task_id: Uuid,
    tenant_id: Uuid,
    checkpoint: &serde_json::Value,
) -> Result<(), InfraError> {
    sqlx::query(
        r#"
        UPDATE tasks
        SET result = $3,
            heartbeat_at = NOW(),
            updated_at = NOW()
        WHERE id = $1 AND tenant_id = $2 AND status <> 'succeeded'
        "#,
    )
    .bind(task_id)
    .bind(tenant_id)
    .bind(checkpoint)
    .execute(pool)
    .await?;
    Ok(())
}

/// Leaves an uncertain infrastructure operation eligible for another remote-state check.
pub async fn mark_task_reconciliation_pending(
    pool: &PgPool,
    task_id: Uuid,
    tenant_id: Uuid,
    error_message: &str,
) -> Result<(), InfraError> {
    let safe_error = redact_secrets(error_message);
    sqlx::query(
        "UPDATE tasks SET status = 'running', error_message = $3, heartbeat_at = NOW(), updated_at = NOW() \
         WHERE id = $1 AND tenant_id = $2 AND status <> 'succeeded'",
    )
    .bind(task_id)
    .bind(tenant_id)
    .bind(safe_error)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn mark_task_failed(
    pool: &PgPool,
    task_id: Uuid,
    tenant_id: Uuid,
    error_message: &str,
) -> Result<(), InfraError> {
    let safe_err = redact_secrets(error_message);
    let mut tx = pool.begin().await?;
    let updated = sqlx::query(
        r#"
        UPDATE tasks
        SET status = 'failed',
            error_message = $2,
            finished_at = NOW(),
            heartbeat_at = NOW(),
            updated_at = NOW()
        WHERE id = $1 AND tenant_id = $3 AND status <> 'succeeded'
        "#,
    )
    .bind(task_id)
    .bind(&safe_err)
    .bind(tenant_id)
    .execute(&mut *tx)
    .await?;

    if updated.rows_affected() > 0 {
        sqlx::query(
            r#"
            INSERT INTO task_events (task_id, tenant_id, status, progress_pct, message)
            VALUES ($1, $2, 'failed', 100, $3)
            "#,
        )
        .bind(task_id)
        .bind(tenant_id)
        .bind(&safe_err)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(())
}

/// Recovers tasks left in `running` whose heartbeat expired beyond `stale_minutes`.
/// Excludes `execute_approved_action`, which must go through remote-state reconciliation.
pub async fn recover_stale_tasks(pool: &PgPool, stale_minutes: i64) -> Result<u64, InfraError> {
    let result = sqlx::query(
        r#"
        UPDATE tasks
        SET status = 'failed',
            error_message = 'worker heartbeat expired; marked failed for reconciliation',
            finished_at = NOW(),
            updated_at = NOW()
        WHERE status = 'running'
          AND task_type <> 'execute_approved_action'
          AND heartbeat_at < NOW() - ($1::TEXT || ' minutes')::INTERVAL
        "#,
    )
    .bind(stale_minutes.max(1))
    .execute(pool)
    .await?;

    Ok(result.rows_affected())
}
