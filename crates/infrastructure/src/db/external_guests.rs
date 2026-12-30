//! Proposals for existing guests which are not managed by Nightly/OpenTofu.
use crate::{InfraError, proxmox_lifecycle::ExternalGuestTarget};
use nightly_domain::{ApprovalRecord, AuthContext, DomainError};
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

pub const START: &str = "start_external_guest";
pub const SHUTDOWN: &str = "shutdown_external_guest";
pub const RESTART: &str = "restart_external_guest";

pub fn is_external_action(action: &str) -> bool {
    matches!(action, START | SHUTDOWN | RESTART)
}

pub async fn managed_vmids(pool: &PgPool) -> Result<Vec<i32>, InfraError> {
    Ok(sqlx::query_scalar(
        "SELECT vmid FROM vmid_allocations WHERE status IN ('allocated','reserved')
         UNION SELECT vmid FROM resources WHERE vmid IS NOT NULL AND observed_state NOT IN ('cancelled','deleted')",
    ).fetch_all(pool).await?)
}

/// Hold the same VMID execution lock as managed resource operations.
pub async fn lock_external<'a>(
    pool: &'a PgPool,
    vmid: i32,
) -> Result<Transaction<'a, Postgres>, InfraError> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(77002,$1)")
        .bind(vmid)
        .execute(&mut *tx)
        .await?;
    Ok(tx)
}

pub async fn require_unmanaged(
    tx: &mut Transaction<'_, Postgres>,
    vmid: i32,
) -> Result<(), InfraError> {
    let managed: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM vmid_allocations WHERE vmid=$1 AND status IN ('allocated','reserved')
         UNION SELECT 1 FROM resources WHERE vmid=$1 AND observed_state NOT IN ('cancelled','deleted'))",
    ).bind(vmid).fetch_one(&mut **tx).await?;
    if managed {
        return Err(DomainError::Conflict(
            "VMID gerenciado ou reservado; use as ferramentas de projeto".into(),
        )
        .into());
    }
    Ok(())
}

pub async fn active_nite_admin(
    pool: &PgPool,
    tenant: Uuid,
    user: Uuid,
) -> Result<bool, InfraError> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM tenant_memberships m
        JOIN tenants t ON t.id=m.tenant_id AND t.slug='nite' AND t.status='active'
        JOIN users u ON u.id=m.user_id AND u.status='active'
        WHERE m.tenant_id=$1 AND m.user_id=$2 AND m.role='admin')",
    )
    .bind(tenant)
    .bind(user)
    .fetch_one(pool)
    .await?)
}

pub async fn propose(
    pool: &PgPool,
    auth: &AuthContext,
    action: &str,
    target: &ExternalGuestTarget,
) -> Result<ApprovalRecord, InfraError> {
    if !super::mcp_pair::can_access_cluster(auth)
        || !active_nite_admin(pool, auth.tenant_id, auth.user_id).await?
        || !is_external_action(action)
    {
        return Err(
            DomainError::Forbidden("operação externa exige administrador NITE".into()).into(),
        );
    }
    target.validate()?;
    let mut tx = lock_external(pool, target.vmid).await?;
    require_unmanaged(&mut tx, target.vmid).await?;
    let busy: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM approvals a
         WHERE a.action_name IN ('start_external_guest','shutdown_external_guest','restart_external_guest')
           AND a.normalized_params->>'vmid'=$1
           AND ((a.status='pending' AND a.expires_at>NOW())
             OR (a.status='approved' AND EXISTS(SELECT 1 FROM tasks t WHERE t.tenant_id=a.tenant_id
               AND t.payload->>'approval_id'=a.id::text AND t.status IN ('queued','running')))))",
    ).bind(target.vmid.to_string()).fetch_one(&mut *tx).await?;
    if busy {
        return Err(DomainError::Conflict(
            "já existe operação externa pendente para o VMID".into(),
        )
        .into());
    }
    let label = match action {
        START => "Iniciar",
        SHUTDOWN => "Desligar",
        RESTART => "Reiniciar",
        _ => unreachable!(),
    };
    let summary = format!(
        "{label} {} {} (VMID {}, nó {}) — recurso externo, sem projeto",
        target.resource_type, target.name, target.vmid, target.node
    );
    let params = serde_json::to_value(target)
        .map_err(|_| DomainError::Validation("alvo inválido".into()))?;
    let row = sqlx::query("INSERT INTO approvals (tenant_id,requested_by_actor,action_name,risk_level,summary,normalized_params,status,expires_at)
        VALUES ($1,$2,$3,$4,$5,$6,'pending',NOW()+INTERVAL '15 minutes') RETURNING *")
        .bind(auth.tenant_id).bind(format!("mcp:{}",auth.user_id)).bind(action)
        .bind(if action == START {"moderate"} else {"destructive"})
        .bind(summary).bind(params).fetch_one(&mut *tx).await?;
    let approval = super::approvals::map_approval_row(row);
    sqlx::query("INSERT INTO audit_events (tenant_id,approval_id,actor_kind,actor_id,action,policy_decision,correlation_id,payload,outcome)
        VALUES ($1,$2,'user',$3,'mcp_proposal_created','pending_human_approval',$4,jsonb_build_object('action',$5::text,'vmid',$6::int),'pending')")
        .bind(auth.tenant_id).bind(approval.id).bind(auth.user_id.to_string()).bind(approval.id.to_string())
        .bind(action).bind(target.vmid).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(approval)
}
