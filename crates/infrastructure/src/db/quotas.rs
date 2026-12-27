use chrono::{Duration, Utc};
use nightly_domain::{
    DomainError, QuotaDelta, QuotaLimits, QuotaPolicyRecord, QuotaSummary, QuotaUsage,
    ResourceType, TaskRecord,
};
use sqlx::{PgPool, Postgres, Row, Transaction};
use uuid::Uuid;

use crate::db::tasks::{insert_task_in_tx, map_task_row};
use crate::error::InfraError;

pub(super) async fn lock_quota_tenant(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    tenant_id: Uuid,
) -> Result<(), InfraError> {
    sqlx::query("SELECT id FROM tenants WHERE id = $1 FOR UPDATE")
        .bind(tenant_id)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or_else(|| DomainError::NotFound("tenant not found".into()))?;
    Ok(())
}

fn map_policy(row: &sqlx::postgres::PgRow) -> QuotaPolicyRecord {
    QuotaPolicyRecord {
        id: row.get("id"),
        scope_type: row.get("scope_type"),
        scope_id: row.get("scope_id"),
        tenant_id: row.get("tenant_id"),
        limits: QuotaLimits {
            max_cpu_cores: row.get("max_cpu_cores"),
            max_memory_mib: row.get("max_memory_mib"),
            max_storage_gib: row.get("max_storage_gib"),
            max_vms: row.get("max_vms"),
            max_lxcs: row.get("max_lxcs"),
            max_applications: row.get("max_applications"),
            warn_threshold_pct: row.get("warn_threshold_pct"),
            critical_threshold_pct: row.get("critical_threshold_pct"),
        },
        explicit_override: row.get("explicit_override"),
        is_placeholder: row.get("is_placeholder"),
        note: row.get("note"),
        updated_at: row.get("updated_at"),
    }
}

pub async fn get_tenant_quota_summary(
    pool: &PgPool,
    tenant_id: Uuid,
) -> Result<QuotaSummary, InfraError> {
    let mut tx = pool.begin().await?;
    let summary = get_tenant_quota_summary_in_tx(&mut tx, tenant_id, None, None).await?;
    tx.commit().await?;
    Ok(summary)
}

pub async fn get_user_quota_summary(
    pool: &PgPool,
    tenant_id: Uuid,
    user_id: Uuid,
) -> Result<QuotaSummary, InfraError> {
    let mut tx = pool.begin().await?;
    let summary = get_tenant_quota_summary_in_tx(&mut tx, tenant_id, Some(user_id), None).await?;
    tx.commit().await?;
    Ok(summary)
}

pub(crate) async fn evaluate_quota_scopes_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    tenant_id: Uuid,
    user_id: Option<Uuid>,
    project_id: Uuid,
    delta: &QuotaDelta,
) -> Result<(), InfraError> {
    let tenant = get_tenant_quota_summary_in_tx(tx, tenant_id, None, None).await?;
    nightly_policy::evaluate_reservation(
        &tenant.limits,
        &tenant.allocated,
        &tenant.reserved,
        delta,
    )?;
    if let Some(user_id) = user_id {
        let user = get_tenant_quota_summary_in_tx(tx, tenant_id, Some(user_id), None).await?;
        nightly_policy::evaluate_reservation(&user.limits, &user.allocated, &user.reserved, delta)?;
    }
    let project = get_tenant_quota_summary_in_tx(tx, tenant_id, None, Some(project_id)).await?;
    nightly_policy::evaluate_reservation(
        &project.limits,
        &project.allocated,
        &project.reserved,
        delta,
    )?;
    Ok(())
}

pub(crate) async fn get_tenant_quota_summary_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    tenant_id: Uuid,
    user_id: Option<Uuid>,
    project_id: Option<Uuid>,
) -> Result<QuotaSummary, InfraError> {
    let rows = sqlx::query(
        r#"
        SELECT
            id, scope_type, scope_id, tenant_id,
            max_cpu_cores, max_memory_mib, max_storage_gib,
            max_vms, max_lxcs, max_applications,
            warn_threshold_pct, critical_threshold_pct,
            explicit_override, is_placeholder, note, updated_at
        FROM quota_policies
        WHERE scope_type = 'platform'
           OR (scope_type = 'tenant' AND scope_id = $1)
           OR (scope_type = 'user' AND scope_id = $2)
           OR (scope_type = 'project' AND scope_id = $3)
        "#,
    )
    .bind(tenant_id)
    .bind(user_id)
    .bind(project_id)
    .fetch_all(&mut **tx)
    .await?;

    let policies: Vec<QuotaPolicyRecord> = rows.iter().map(map_policy).collect();
    let platform = policies.iter().find(|p| p.scope_type == "platform");
    let tenant = policies.iter().find(|p| p.scope_type == "tenant");
    let user = policies.iter().find(|p| p.scope_type == "user");
    let project = policies.iter().find(|p| p.scope_type == "project");

    let limits = nightly_policy::compute_effective_limits(platform, tenant, user, project);

    let allocated_row = sqlx::query(
        r#"
        SELECT
            COALESCE(SUM(a.cpu_cores), 0)::INT AS cpu_cores,
            COALESCE(SUM(a.memory_mib), 0)::BIGINT AS memory_mib,
            COALESCE(SUM(a.storage_gib), 0)::BIGINT AS storage_gib,
            COALESCE(COUNT(*) FILTER (WHERE r.resource_type = 'vm'), 0)::INT AS vms,
            COALESCE(COUNT(*) FILTER (WHERE r.resource_type = 'lxc'), 0)::INT AS lxcs
        FROM resource_allocations a
        INNER JOIN resources r ON r.id = a.resource_id AND r.tenant_id = a.tenant_id
        WHERE a.tenant_id = $1
          AND ($2::uuid IS NULL OR r.created_by = $2)
          AND ($3::uuid IS NULL OR r.project_id = $3)
        "#,
    )
    .bind(tenant_id)
    .bind(user_id)
    .bind(project_id)
    .fetch_one(&mut **tx)
    .await?;

    let allocated = QuotaUsage {
        cpu_cores: allocated_row.get("cpu_cores"),
        memory_mib: allocated_row.get("memory_mib"),
        storage_gib: allocated_row.get("storage_gib"),
        vms: allocated_row.get("vms"),
        lxcs: allocated_row.get("lxcs"),
    };

    let reserved_row = sqlx::query(
        r#"
        SELECT
            COALESCE(SUM(delta_cpu_cores), 0)::INT AS cpu_cores,
            COALESCE(SUM(delta_memory_mib), 0)::BIGINT AS memory_mib,
            COALESCE(SUM(delta_storage_gib), 0)::BIGINT AS storage_gib,
            COALESCE(SUM(delta_vms), 0)::INT AS vms,
            COALESCE(SUM(delta_lxcs), 0)::INT AS lxcs
        FROM quota_reservations
        WHERE tenant_id = $1 AND status = 'active' AND expires_at > NOW()
          AND ($2::uuid IS NULL OR user_id = $2)
          AND ($3::uuid IS NULL OR project_id = $3)
        "#,
    )
    .bind(tenant_id)
    .bind(user_id)
    .bind(project_id)
    .fetch_one(&mut **tx)
    .await?;

    let reserved = QuotaUsage {
        cpu_cores: reserved_row.get("cpu_cores"),
        memory_mib: reserved_row.get("memory_mib"),
        storage_gib: reserved_row.get("storage_gib"),
        vms: reserved_row.get("vms"),
        lxcs: reserved_row.get("lxcs"),
    };

    let reference = project.or(user).or(tenant).or(platform);
    Ok(QuotaSummary {
        tenant_id,
        limits,
        allocated,
        reserved,
        is_placeholder: reference.map(|p| p.is_placeholder).unwrap_or(true),
        note: reference.map(|p| p.note.clone()).unwrap_or_default(),
        updated_at: reference.map(|p| p.updated_at).unwrap_or_else(Utc::now),
    })
}

pub async fn upsert_tenant_quota_policy(
    pool: &PgPool,
    tenant_id: Uuid,
    limits: &QuotaLimits,
    note: &str,
    updated_by: Uuid,
) -> Result<QuotaSummary, InfraError> {
    sqlx::query(
        r#"
        INSERT INTO quota_policies (
            scope_type, scope_id, tenant_id,
            max_cpu_cores, max_memory_mib, max_storage_gib,
            max_vms, max_lxcs, max_applications,
            warn_threshold_pct, critical_threshold_pct,
            explicit_override, is_placeholder, note, updated_by, updated_at
        )
        VALUES (
            'tenant', $1, $1,
            $2, $3, $4,
            $5, $6, $7,
            $8, $9,
            FALSE, FALSE, $10, $11, NOW()
        )
        ON CONFLICT (scope_type, scope_id) DO UPDATE SET
            max_cpu_cores = EXCLUDED.max_cpu_cores,
            max_memory_mib = EXCLUDED.max_memory_mib,
            max_storage_gib = EXCLUDED.max_storage_gib,
            max_vms = EXCLUDED.max_vms,
            max_lxcs = EXCLUDED.max_lxcs,
            max_applications = EXCLUDED.max_applications,
            warn_threshold_pct = EXCLUDED.warn_threshold_pct,
            critical_threshold_pct = EXCLUDED.critical_threshold_pct,
            is_placeholder = FALSE,
            note = EXCLUDED.note,
            updated_by = EXCLUDED.updated_by,
            updated_at = NOW()
        "#,
    )
    .bind(tenant_id)
    .bind(limits.max_cpu_cores)
    .bind(limits.max_memory_mib)
    .bind(limits.max_storage_gib)
    .bind(limits.max_vms)
    .bind(limits.max_lxcs)
    .bind(limits.max_applications)
    .bind(limits.warn_threshold_pct)
    .bind(limits.critical_threshold_pct)
    .bind(note)
    .bind(updated_by)
    .execute(pool)
    .await?;

    get_tenant_quota_summary(pool, tenant_id).await
}

pub async fn upsert_user_quota_policy(
    pool: &PgPool,
    tenant_id: Uuid,
    user_id: Uuid,
    limits: &QuotaLimits,
    note: &str,
    updated_by: Uuid,
) -> Result<QuotaSummary, InfraError> {
    let mut tx = pool.begin().await?;
    lock_quota_tenant(&mut tx, tenant_id).await?;
    let res = sqlx::query(
        r#"
        INSERT INTO quota_policies (
            scope_type, scope_id, tenant_id,
            max_cpu_cores, max_memory_mib, max_storage_gib,
            max_vms, max_lxcs, max_applications,
            warn_threshold_pct, critical_threshold_pct,
            explicit_override, is_placeholder, note, updated_by, updated_at
        )
        SELECT 'user', $2, $1, $3, $4, $5, $6, $7, $8,
               $9, $10, FALSE, FALSE, $11, $12, NOW()
        FROM tenant_memberships WHERE tenant_id=$1 AND user_id=$2
        ON CONFLICT (scope_type, scope_id) DO UPDATE SET
            max_cpu_cores=EXCLUDED.max_cpu_cores,
            max_memory_mib=EXCLUDED.max_memory_mib,
            max_storage_gib=EXCLUDED.max_storage_gib,
            max_vms=EXCLUDED.max_vms,
            max_lxcs=EXCLUDED.max_lxcs,
            max_applications=EXCLUDED.max_applications,
            warn_threshold_pct=EXCLUDED.warn_threshold_pct,
            critical_threshold_pct=EXCLUDED.critical_threshold_pct,
            is_placeholder=FALSE,
            note=EXCLUDED.note,
            updated_by=EXCLUDED.updated_by,
            updated_at=NOW()
        WHERE quota_policies.tenant_id=EXCLUDED.tenant_id
        "#,
    )
    .bind(tenant_id)
    .bind(user_id)
    .bind(limits.max_cpu_cores)
    .bind(limits.max_memory_mib)
    .bind(limits.max_storage_gib)
    .bind(limits.max_vms)
    .bind(limits.max_lxcs)
    .bind(limits.max_applications)
    .bind(limits.warn_threshold_pct)
    .bind(limits.critical_threshold_pct)
    .bind(note)
    .bind(updated_by)
    .execute(&mut *tx)
    .await?;
    if res.rows_affected() == 0 {
        return Err(DomainError::NotFound("usuário não encontrado no tenant".into()).into());
    }
    sqlx::query(
        "INSERT INTO audit_events (tenant_id,actor_kind,actor_id,action,policy_decision,correlation_id,payload,outcome)
         VALUES ($1,'user',$2,'user_quota_updated','allowed',$3,$4,'succeeded')",
    )
    .bind(tenant_id)
    .bind(updated_by.to_string())
    .bind(user_id.to_string())
    .bind(serde_json::json!({"user_id": user_id, "limits": limits}))
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    get_user_quota_summary(pool, tenant_id, user_id).await
}

#[derive(Debug, Clone)]
pub struct ReserveQuotaParams {
    pub tenant_id: Uuid,
    pub project_id: Uuid,
    pub user_id: Option<Uuid>,
    pub resource_type: ResourceType,
    pub cpu_cores: i32,
    pub memory_mib: i64,
    pub storage_gib: i64,
    pub idempotency_key: String,
    pub ttl_minutes: i64,
}

#[derive(Debug, Clone)]
pub struct ReservedQuotaResult {
    pub reservation_id: Uuid,
    pub task: TaskRecord,
}

/// Executes transactional quota reservation with deterministic row locks:
/// `tenants` FOR UPDATE -> `projects` FOR UPDATE -> sum allocations & reservations
/// -> enforce effective limits -> insert `quota_reservations` and `tasks` atomically.
pub async fn reserve_quota_and_create_task(
    pool: &PgPool,
    params: ReserveQuotaParams,
) -> Result<ReservedQuotaResult, InfraError> {
    if params.cpu_cores <= 0 || params.memory_mib <= 0 || params.storage_gib <= 0 {
        return Err(DomainError::Validation(
            "quota request dimensions must be positive".to_string(),
        )
        .into());
    }

    let mut tx = pool.begin().await?;

    // 1. Lock tenant row first (deterministic lock ordering prevents deadlocks)
    lock_quota_tenant(&mut tx, params.tenant_id).await?;

    // 2. Lock project row and verify it belongs to this tenant
    let project_exists =
        sqlx::query("SELECT id FROM projects WHERE id = $1 AND tenant_id = $2 FOR UPDATE")
            .bind(params.project_id)
            .bind(params.tenant_id)
            .fetch_optional(&mut *tx)
            .await?;
    if project_exists.is_none() {
        return Err(DomainError::NotFound("project not found in tenant".to_string()).into());
    }

    // 3. Recompute effective limits & current consumption inside lock
    let delta = QuotaDelta {
        cpu_cores: params.cpu_cores,
        memory_mib: params.memory_mib,
        storage_gib: params.storage_gib,
        vms: i32::from(params.resource_type == ResourceType::Vm),
        lxcs: i32::from(params.resource_type == ResourceType::Lxc),
    };

    evaluate_quota_scopes_in_tx(
        &mut tx,
        params.tenant_id,
        params.user_id,
        params.project_id,
        &delta,
    )
    .await?;

    // 4. Insert reservation and queued task atomically
    let expires_at = Utc::now() + Duration::minutes(params.ttl_minutes.max(1));
    let reservation_row = sqlx::query(
        r#"
        INSERT INTO quota_reservations (
            tenant_id, project_id, user_id, operation_key, resource_type,
            delta_cpu_cores, delta_memory_mib, delta_storage_gib, delta_vms, delta_lxcs,
            status, expires_at
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, 'active', $11)
        RETURNING id
        "#,
    )
    .bind(params.tenant_id)
    .bind(params.project_id)
    .bind(params.user_id)
    .bind(&params.idempotency_key)
    .bind(params.resource_type.as_str())
    .bind(delta.cpu_cores)
    .bind(delta.memory_mib)
    .bind(delta.storage_gib)
    .bind(delta.vms)
    .bind(delta.lxcs)
    .bind(expires_at)
    .fetch_one(&mut *tx)
    .await?;

    let reservation_id: Uuid = reservation_row.get("id");

    let task_payload = serde_json::json!({
        "reservation_id": reservation_id,
        "resource_type": params.resource_type.as_str(),
        "cpu_cores": params.cpu_cores,
        "memory_mib": params.memory_mib,
        "storage_gib": params.storage_gib,
        "dry_run": true,
    });

    let task_row = insert_task_in_tx(
        &mut tx,
        params.tenant_id,
        Some(params.project_id),
        params.user_id,
        "validate_quota_reservation",
        &params.idempotency_key,
        &task_payload,
    )
    .await?;

    tx.commit().await?;

    Ok(ReservedQuotaResult {
        reservation_id,
        task: map_task_row(task_row),
    })
}

pub async fn release_reservation(
    pool: &PgPool,
    tenant_id: Uuid,
    reservation_id: Uuid,
) -> Result<(), InfraError> {
    sqlx::query(
        r#"
        UPDATE quota_reservations
        SET status = 'released', updated_at = NOW()
        WHERE id = $1 AND tenant_id = $2 AND status = 'active'
        "#,
    )
    .bind(reservation_id)
    .bind(tenant_id)
    .execute(pool)
    .await?;
    Ok(())
}
