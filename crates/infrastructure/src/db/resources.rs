use chrono::{Duration, Utc};
use nightly_domain::{ApprovalRecord, DomainError, ManagedResource, QuotaDelta, ResourceType};
use sqlx::{PgPool, Row, postgres::PgRow};
use uuid::Uuid;

use crate::db::{
    approvals::map_approval_row,
    quotas::{evaluate_quota_scopes_in_tx, lock_quota_tenant},
    vmid::allocate_next_vmid,
};
use crate::error::InfraError;

pub fn map_resource_row(row: PgRow) -> ManagedResource {
    ManagedResource {
        id: row.get("id"),
        tenant_id: row.get("tenant_id"),
        project_id: row.get("project_id"),
        name: row.get("name"),
        resource_type: row.get("resource_type"),
        vmid: row.get("vmid"),
        node: row.get("node"),
        template: row.get("template"),
        ssh_username: row.try_get("ssh_username").ok().flatten(),
        os_type: row.get("os_type"),
        storage_pool: row.get("storage_pool"),
        bridge: row.get("bridge"),
        cpu_cores: row.get("cpu_cores"),
        memory_mib: row.get("memory_mib"),
        storage_gib: row.get("storage_gib"),
        desired_state: row.get("desired_state"),
        observed_state: row.get("observed_state"),
        tofu_state_key: row.get("tofu_state_key"),
        ipv4_address: row.get("ipv4_address"),
        domain: row.get("domain"),
        last_error: row.get("last_error"),
        created_at: row.get("created_at"),
        updated_at: row.get("updated_at"),
    }
}

pub async fn list_resources(
    pool: &PgPool,
    tenant_id: Uuid,
    project_id: Option<Uuid>,
) -> Result<Vec<ManagedResource>, InfraError> {
    let rows = if let Some(pid) = project_id {
        sqlx::query(
            r#"
            SELECT
                r.id, r.tenant_id, r.project_id, r.name, r.resource_type, r.vmid, r.node,
                r.template, r.os_type, r.storage_pool, r.bridge,
                (SELECT ap.normalized_params->>'ssh_username' FROM approvals ap WHERE ap.resource_id = r.id AND ap.tenant_id = r.tenant_id AND ap.action_name = 'create_vm' ORDER BY ap.created_at DESC LIMIT 1) AS ssh_username,
                COALESCE(a.cpu_cores, 0)::INT AS cpu_cores,
                COALESCE(a.memory_mib, 0)::BIGINT AS memory_mib,
                COALESCE(a.storage_gib, 0)::BIGINT AS storage_gib,
                r.desired_state, r.observed_state, r.tofu_state_key,
                r.ipv4_address, r.domain, r.last_error, r.created_at, r.updated_at
            FROM resources r
            LEFT JOIN resource_allocations a ON a.resource_id = r.id AND a.tenant_id = r.tenant_id
            WHERE r.tenant_id = $1 AND r.project_id = $2
            ORDER BY r.created_at DESC
            "#,
        )
        .bind(tenant_id)
        .bind(pid)
        .fetch_all(pool)
        .await?
    } else {
        sqlx::query(
            r#"
            SELECT
                r.id, r.tenant_id, r.project_id, r.name, r.resource_type, r.vmid, r.node,
                r.template, r.os_type, r.storage_pool, r.bridge,
                (SELECT ap.normalized_params->>'ssh_username' FROM approvals ap WHERE ap.resource_id = r.id AND ap.tenant_id = r.tenant_id AND ap.action_name = 'create_vm' ORDER BY ap.created_at DESC LIMIT 1) AS ssh_username,
                COALESCE(a.cpu_cores, 0)::INT AS cpu_cores,
                COALESCE(a.memory_mib, 0)::BIGINT AS memory_mib,
                COALESCE(a.storage_gib, 0)::BIGINT AS storage_gib,
                r.desired_state, r.observed_state, r.tofu_state_key,
                r.ipv4_address, r.domain, r.last_error, r.created_at, r.updated_at
            FROM resources r
            LEFT JOIN resource_allocations a ON a.resource_id = r.id AND a.tenant_id = r.tenant_id
            WHERE r.tenant_id = $1
            ORDER BY r.created_at DESC
            "#,
        )
        .bind(tenant_id)
        .fetch_all(pool)
        .await?
    };

    Ok(rows.into_iter().map(map_resource_row).collect())
}

pub async fn get_resource(
    pool: &PgPool,
    tenant_id: Uuid,
    resource_id: Uuid,
) -> Result<Option<ManagedResource>, InfraError> {
    let row = sqlx::query(
        r#"
        SELECT
            r.id, r.tenant_id, r.project_id, r.name, r.resource_type, r.vmid, r.node,
            r.template, r.os_type, r.storage_pool, r.bridge,
            (SELECT ap.normalized_params->>'ssh_username' FROM approvals ap WHERE ap.resource_id = r.id AND ap.tenant_id = r.tenant_id AND ap.action_name = 'create_vm' ORDER BY ap.created_at DESC LIMIT 1) AS ssh_username,
            COALESCE(a.cpu_cores, 0)::INT AS cpu_cores,
            COALESCE(a.memory_mib, 0)::BIGINT AS memory_mib,
            COALESCE(a.storage_gib, 0)::BIGINT AS storage_gib,
            r.desired_state, r.observed_state, r.tofu_state_key,
            r.ipv4_address, r.domain, r.last_error, r.created_at, r.updated_at
        FROM resources r
        LEFT JOIN resource_allocations a ON a.resource_id = r.id AND a.tenant_id = r.tenant_id
        WHERE r.tenant_id = $1 AND r.id = $2
        "#,
    )
    .bind(tenant_id)
    .bind(resource_id)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(map_resource_row))
}

#[derive(Debug, Clone)]
pub struct ProposeCreateResourceParams {
    pub tenant_id: Uuid,
    pub project_id: Uuid,
    pub requested_by_user_id: Option<Uuid>,
    pub requested_by_actor: String,
    pub app_env: String,
    pub resource_type: ResourceType,
    pub hostname: String,
    pub node: String,
    pub template: String,
    pub os_type: String,
    pub storage_pool: String,
    pub bridge: String,
    pub ipv4_cidr: Option<String>,
    pub ssh_public_key: Option<String>,
    pub ssh_username: Option<String>,
    pub cpu_cores: i32,
    pub memory_mib: i64,
    pub storage_gib: i64,
    pub existing_cluster_vmids: Vec<i64>,
}

#[derive(Debug, Clone)]
pub struct ProposedResourceOutcome {
    pub resource: ManagedResource,
    pub approval: ApprovalRecord,
}

// Keep a durable audit trail in the same transaction as MCP proposals.
async fn audit_mcp_proposal(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    actor: &str,
    approval: &ApprovalRecord,
    user_id: Option<Uuid>,
) -> Result<(), InfraError> {
    if !actor.starts_with("mcp:") {
        return Ok(());
    }
    let user_id = user_id.ok_or_else(|| DomainError::Forbidden("identidade MCP ausente".into()))?;
    sqlx::query(
        "INSERT INTO audit_events (tenant_id,project_id,resource_id,approval_id,actor_kind,actor_id,action,policy_decision,correlation_id,payload,outcome)
         VALUES ($1,$2,$3,$4,'user',$5,'mcp_proposal_created','pending_human_approval',$6,jsonb_build_object('action',$7::text),'pending')"
    ).bind(approval.tenant_id).bind(approval.project_id).bind(approval.resource_id).bind(approval.id)
        .bind(user_id.to_string()).bind(approval.id.to_string()).bind(&approval.action_name).execute(&mut **tx).await?;
    Ok(())
}

// Both proposal paths hold the tenant lock until the approval and reservation commit.
async fn reserve_resource_delta(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    tenant_id: Uuid,
    project_id: Uuid,
    user_id: Option<Uuid>,
    resource_type: &str,
    delta: QuotaDelta,
    expires_at: chrono::DateTime<Utc>,
) -> Result<Uuid, InfraError> {
    evaluate_quota_scopes_in_tx(tx, tenant_id, user_id, project_id, &delta).await?;

    let operation_key = Uuid::new_v4().to_string();

    let reservation_id: Uuid = sqlx::query(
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
    .bind(tenant_id)
    .bind(project_id)
    .bind(user_id)
    .bind(&operation_key)
    .bind(resource_type)
    .bind(delta.cpu_cores)
    .bind(delta.memory_mib)
    .bind(delta.storage_gib)
    .bind(delta.vms)
    .bind(delta.lxcs)
    .bind(expires_at)
    .fetch_one(&mut **tx)
    .await?
    .get("id");

    Ok(reservation_id)
}

/// Atomically locks tenant/project, reserves quota, allocates unique VMID (100+ VM, 200+ LXC,
/// skipping existing cluster IDs), inserts resource in `pending_approval`, and inserts a
/// `pending` human approval record. Zero Proxmox writes happen here!
pub async fn propose_create_resource(
    pool: &PgPool,
    params: ProposeCreateResourceParams,
) -> Result<ProposedResourceOutcome, InfraError> {
    if params.cpu_cores <= 0 || params.memory_mib <= 0 || params.storage_gib <= 0 {
        return Err(DomainError::Validation(
            "cpu_cores, memory_mib e storage_gib devem ser positivos".to_string(),
        )
        .into());
    }

    let hostname = params.hostname.trim().to_ascii_lowercase();
    if hostname.is_empty()
        || !hostname
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    {
        return Err(DomainError::Validation(
            "hostname deve conter apenas letras minúsculas, números e hífen".to_string(),
        )
        .into());
    }

    let ssh_public_key = params
        .ssh_public_key
        .as_deref()
        .map(str::trim)
        .filter(|key| !key.is_empty())
        .map(str::to_string);
    if let Some(key) = &ssh_public_key {
        let valid_prefix = ["ssh-ed25519 ", "ssh-rsa ", "ecdsa-sha2-"]
            .iter()
            .any(|prefix| key.starts_with(prefix));
        if !valid_prefix || key.contains(['\r', '\n']) || key.len() > 16_384 {
            return Err(DomainError::Validation(
                "ssh_public_key deve ser uma única chave pública OpenSSH válida".to_string(),
            )
            .into());
        }
    }

    let ssh_username = params
        .ssh_username
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if params.resource_type == ResourceType::Vm && params.template.starts_with("vm-template:") {
        if ssh_public_key.is_none() {
            return Err(DomainError::Validation(
                "chave pública SSH obrigatória para VM com Cloud-Init".into(),
            )
            .into());
        }
        if !ssh_username.is_some_and(|s| {
            s.len() <= 32
                && s.chars().next().is_some_and(|c| c.is_ascii_lowercase())
                && s.chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
        }) {
            return Err(DomainError::Validation(
                "usuário SSH inválido para VM com Cloud-Init".into(),
            )
            .into());
        }
    }

    let mut tx = pool.begin().await?;

    // 1. Deterministic lock ordering: tenant -> project
    lock_quota_tenant(&mut tx, params.tenant_id).await?;

    let project_exists =
        sqlx::query("SELECT id FROM projects WHERE id = $1 AND tenant_id = $2 FOR UPDATE")
            .bind(params.project_id)
            .bind(params.tenant_id)
            .fetch_optional(&mut *tx)
            .await?;
    if project_exists.is_none() {
        return Err(
            DomainError::NotFound("projeto não encontrado neste tenant".to_string()).into(),
        );
    }
    if params.requested_by_actor.starts_with("mcp:") {
        // Reject repeated create requests while a proposal for this hostname is live.
        let busy: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM resources r JOIN approvals a ON a.resource_id=r.id AND a.tenant_id=r.tenant_id
             WHERE r.tenant_id=$1 AND r.project_id=$2 AND r.name=$3 AND a.action_name IN ('create_lxc','create_vm')
             AND ((a.status='pending' AND a.expires_at>NOW()) OR
             (a.status='approved' AND EXISTS (SELECT 1 FROM tasks t WHERE t.tenant_id=a.tenant_id
              AND t.idempotency_key='approval-exec-' || a.id::text AND t.status IN ('queued','running')))))"
        ).bind(params.tenant_id).bind(params.project_id).bind(&hostname).fetch_one(&mut *tx).await?;
        if busy {
            return Err(DomainError::Conflict("proposta de criacao ja pendente".into()).into());
        }
    }

    let delta = QuotaDelta {
        cpu_cores: params.cpu_cores,
        memory_mib: params.memory_mib,
        storage_gib: params.storage_gib,
        vms: i32::from(params.resource_type == ResourceType::Vm),
        lxcs: i32::from(params.resource_type == ResourceType::Lxc),
    };
    let expires_at = Utc::now() + Duration::minutes(60);
    let reservation_id = reserve_resource_delta(
        &mut tx,
        params.tenant_id,
        params.project_id,
        params.requested_by_user_id,
        params.resource_type.as_str(),
        delta,
        expires_at,
    )
    .await?;

    // 3. Allocate unique VMID (100..=199 for VM, 200..=499 for LXC), skipping existing cluster IDs
    let vmid = allocate_next_vmid(
        &mut tx,
        params.tenant_id,
        params.resource_type,
        &params.existing_cluster_vmids,
    )
    .await?;

    let resource_id = Uuid::new_v4();
    let workspace = format!("ws_{}_{}", params.app_env, resource_id.simple());
    let ipv4_value = params
        .ipv4_cidr
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("dhcp");

    sqlx::query(
        r#"
        INSERT INTO resources (
            id, tenant_id, project_id, name, resource_type, vmid, node, template,
            os_type, storage_pool, bridge, desired_state, observed_state,
            tofu_state_key, ipv4_address, created_by
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, 'running', 'pending_approval', $12, $13, $14)
        "#,
    )
    .bind(resource_id)
    .bind(params.tenant_id)
    .bind(params.project_id)
    .bind(&hostname)
    .bind(params.resource_type.as_str())
    .bind(vmid)
    .bind(&params.node)
    .bind(&params.template)
    .bind(&params.os_type)
    .bind(&params.storage_pool)
    .bind(&params.bridge)
    .bind(&workspace)
    .bind(ipv4_value)
    .bind(params.requested_by_user_id)
    .execute(&mut *tx)
    .await?;

    sqlx::query("UPDATE vmid_allocations SET resource_id = $1 WHERE vmid = $2")
        .bind(resource_id)
        .bind(vmid)
        .execute(&mut *tx)
        .await?;

    let action_name = match params.resource_type {
        ResourceType::Lxc => "create_lxc",
        ResourceType::Vm => "create_vm",
    };
    let risk = nightly_policy::classify_action(action_name);
    let normalized_params = serde_json::json!({
        "resource_id": resource_id,
        "project_id": params.project_id,
        "resource_type": params.resource_type.as_str(),
        "vmid": vmid,
        "hostname": hostname,
        "node": params.node,
        "template": params.template,
        "os_type": params.os_type,
        "storage_pool": params.storage_pool,
        "bridge": params.bridge,
        "ipv4_cidr": ipv4_value,
        "ssh_public_key": ssh_public_key,
        "ssh_username": ssh_username,
        "cpu_cores": params.cpu_cores,
        "memory_mib": params.memory_mib,
        "storage_gib": params.storage_gib,
        "workspace": workspace,
    });
    let summary_text = format!(
        "Criar {} {} (VMID {}) em {} — {} vCPU, {} MiB RAM, {} GiB em {}",
        params.resource_type.as_str().to_uppercase(),
        hostname,
        vmid,
        params.node,
        params.cpu_cores,
        params.memory_mib,
        params.storage_gib,
        params.storage_pool
    );

    let approval_row = sqlx::query(
        r#"
        INSERT INTO approvals (
            tenant_id, project_id, resource_id, reservation_id,
            requested_by_actor, action_name, risk_level, summary,
            normalized_params, status, expires_at
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, 'pending', $10)
        RETURNING *
        "#,
    )
    .bind(params.tenant_id)
    .bind(params.project_id)
    .bind(resource_id)
    .bind(reservation_id)
    .bind(&params.requested_by_actor)
    .bind(action_name)
    .bind(risk.as_str())
    .bind(&summary_text)
    .bind(&normalized_params)
    .bind(expires_at)
    .fetch_one(&mut *tx)
    .await?;

    let approval = map_approval_row(approval_row);
    audit_mcp_proposal(
        &mut tx,
        &params.requested_by_actor,
        &approval,
        params.requested_by_user_id,
    )
    .await?;
    tx.commit().await?;

    let resource = get_resource(pool, params.tenant_id, resource_id)
        .await?
        .ok_or_else(|| DomainError::Internal("created resource missing".to_string()))?;

    Ok(ProposedResourceOutcome { resource, approval })
}

#[derive(Debug, Clone)]
pub struct ProposeActionParams {
    pub tenant_id: Uuid,
    pub resource_id: Uuid,
    pub requested_by_user_id: Option<Uuid>,
    pub requested_by_actor: String,
    pub action: String,
    pub new_cpu_cores: Option<i32>,
    pub new_memory_mib: Option<i64>,
    pub new_storage_gib: Option<i64>,
}

pub async fn propose_resource_action(
    pool: &PgPool,
    params: ProposeActionParams,
) -> Result<ApprovalRecord, InfraError> {
    let action_name = match params.action.as_str() {
        "start" | "start_resource" => "start_resource",
        "shutdown" | "shutdown_resource" => "shutdown_resource",
        "restart" | "restart_resource" => "restart_resource",
        "resize" | "resize_resource" => "resize_resource",
        "delete" | "delete_resource" => "delete_resource",
        other => {
            return Err(
                DomainError::Validation(format!("ação de recurso não suportada: {other}")).into(),
            );
        }
    };

    let mut tx = pool.begin().await?;

    if action_name == "resize_resource" {
        lock_quota_tenant(&mut tx, params.tenant_id).await?;
    }

    let res_row = sqlx::query(
        r#"
        SELECT
            r.id, r.tenant_id, r.project_id, r.name, r.resource_type, r.vmid, r.node,
            r.template, r.os_type, r.storage_pool, r.bridge,
            COALESCE(a.cpu_cores, 0)::INT AS cpu_cores,
            COALESCE(a.memory_mib, 0)::BIGINT AS memory_mib,
            COALESCE(a.storage_gib, 0)::BIGINT AS storage_gib,
            r.desired_state, r.observed_state, r.tofu_state_key,
            r.ipv4_address, r.domain, r.last_error, r.created_by, r.created_at, r.updated_at
        FROM resources r
        LEFT JOIN resource_allocations a ON a.resource_id = r.id AND a.tenant_id = r.tenant_id
        WHERE r.tenant_id = $1 AND r.id = $2
        FOR UPDATE OF r
        "#,
    )
    .bind(params.tenant_id)
    .bind(params.resource_id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| DomainError::NotFound("recurso não encontrado neste tenant".to_string()))?;

    let resource_owner: Option<Uuid> = res_row.get("created_by");
    let res = map_resource_row(res_row);
    if matches!(
        res.observed_state.as_str(),
        "pending_approval" | "cancelled" | "deleted"
    ) {
        return Err(DomainError::Conflict(format!(
            "recurso em estado '{}' não aceita ações Day-2",
            res.observed_state
        ))
        .into());
    }
    if params.requested_by_actor.starts_with("mcp:") {
        // Serialize with other MCP proposals for the same resource, including conflicting actions.
        let busy: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM approvals a WHERE a.tenant_id=$1 AND a.resource_id=$2
             AND ((a.status='pending' AND a.expires_at>NOW()) OR
             (a.status='approved' AND EXISTS (SELECT 1 FROM tasks t WHERE t.tenant_id=a.tenant_id
              AND t.idempotency_key='approval-exec-' || a.id::text AND t.status IN ('queued','running')))))"
        ).bind(params.tenant_id).bind(res.id).fetch_one(&mut *tx).await?;
        if busy {
            return Err(
                DomainError::Conflict("ja existe operacao pendente para o recurso".into()).into(),
            );
        }
    }

    let expires_at = Utc::now() + Duration::minutes(60);
    let mut reservation_id: Option<Uuid> = None;
    let mut normalized = serde_json::json!({
        "resource_id": res.id,
        "project_id": res.project_id,
        "resource_type": res.resource_type,
        "vmid": res.vmid,
        "node": res.node,
        "hostname": res.name,
        "workspace": res.tofu_state_key,
    });
    if res.resource_type == "lxc" || res.resource_type == "vm" {
        let creation: Option<(Option<String>, Option<String>, Option<String>)> = sqlx::query_as(
            "SELECT normalized_params->>'ssh_public_key', normalized_params->>'ssh_username', normalized_params->>'ipv4_cidr' FROM approvals WHERE tenant_id = $1 AND resource_id = $2 AND action_name = $3 ORDER BY created_at DESC LIMIT 1"
        ).bind(params.tenant_id).bind(res.id).bind(if res.resource_type == "lxc" { "create_lxc" } else { "create_vm" }).fetch_optional(&mut *tx).await?;
        normalized["ssh_public_key"] =
            serde_json::json!(creation.as_ref().and_then(|c| c.0.as_deref()));
        normalized["ssh_username"] =
            serde_json::json!(creation.as_ref().and_then(|c| c.1.as_deref()));
        normalized["ipv4_cidr"] = serde_json::json!(
            creation
                .as_ref()
                .and_then(|c| c.2.as_deref())
                .unwrap_or("dhcp")
        );
    }

    let summary = match action_name {
        "resize_resource" => {
            let busy: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM approvals a
                 WHERE a.tenant_id = $1 AND a.resource_id = $2 AND a.action_name = 'resize_resource'
                   AND ((a.status = 'pending' AND a.expires_at > NOW())
                     OR (a.status = 'approved' AND EXISTS (
                       SELECT 1 FROM tasks t WHERE t.tenant_id = a.tenant_id
                       AND t.idempotency_key = 'approval-exec-' || a.id::text
                       AND t.status IN ('queued', 'running')))))",
            )
            .bind(params.tenant_id)
            .bind(res.id)
            .fetch_one(&mut *tx)
            .await?;
            if busy {
                return Err(DomainError::Conflict(
                    "já existe resize pendente para este recurso".into(),
                )
                .into());
            }
            let cpu = params.new_cpu_cores.unwrap_or(res.cpu_cores);
            let mem = params.new_memory_mib.unwrap_or(res.memory_mib);
            let disk = params.new_storage_gib.unwrap_or(res.storage_gib);
            if cpu <= 0 || mem <= 0 || disk <= 0 {
                return Err(DomainError::Validation(
                    "dimensões de redimensionamento devem ser positivas".to_string(),
                )
                .into());
            }
            if disk < res.storage_gib {
                return Err(DomainError::Validation(
                    "redução de disco não é permitida pelo Proxmox/Nightly".to_string(),
                )
                .into());
            }

            let d_cpu = (cpu - res.cpu_cores).max(0);
            let d_mem = (mem - res.memory_mib).max(0);
            let d_disk = (disk - res.storage_gib).max(0);
            if d_cpu > 0 || d_mem > 0 || d_disk > 0 {
                let rid = reserve_resource_delta(
                    &mut tx,
                    params.tenant_id,
                    res.project_id,
                    resource_owner,
                    &res.resource_type,
                    QuotaDelta {
                        cpu_cores: d_cpu,
                        memory_mib: d_mem,
                        storage_gib: d_disk,
                        vms: 0,
                        lxcs: 0,
                    },
                    expires_at,
                )
                .await?;
                reservation_id = Some(rid);
            }

            normalized["cpu_cores"] = serde_json::json!(cpu);
            normalized["memory_mib"] = serde_json::json!(mem);
            normalized["storage_gib"] = serde_json::json!(disk);
            normalized["template"] = serde_json::json!(res.template);
            normalized["os_type"] = serde_json::json!(res.os_type);
            normalized["storage_pool"] = serde_json::json!(res.storage_pool);
            normalized["bridge"] = serde_json::json!(res.bridge);

            format!(
                "Redimensionar {} (VMID {:?}) para {} vCPU, {} MiB RAM, {} GiB disco",
                res.name, res.vmid, cpu, mem, disk
            )
        }
        "delete_resource" => {
            normalized["template"] = serde_json::json!(res.template);
            normalized["os_type"] = serde_json::json!(res.os_type);
            normalized["storage_pool"] = serde_json::json!(res.storage_pool);
            normalized["bridge"] = serde_json::json!(res.bridge);
            normalized["cpu_cores"] = serde_json::json!(res.cpu_cores);
            normalized["memory_mib"] = serde_json::json!(res.memory_mib);
            normalized["storage_gib"] = serde_json::json!(res.storage_gib);
            format!(
                "EXCLUIR permanentemente {} {} (VMID {:?}) em {:?}",
                res.resource_type.to_uppercase(),
                res.name,
                res.vmid,
                res.node
            )
        }
        "start_resource" => format!("Iniciar {} (VMID {:?})", res.name, res.vmid),
        "shutdown_resource" => format!("Desligar {} (VMID {:?})", res.name, res.vmid),
        "restart_resource" => format!("Reiniciar {} (VMID {:?})", res.name, res.vmid),
        _ => unreachable!(),
    };

    let risk = nightly_policy::classify_action(action_name);
    let approval_row = sqlx::query(
        r#"
        INSERT INTO approvals (
            tenant_id, project_id, resource_id, reservation_id,
            requested_by_actor, action_name, risk_level, summary,
            normalized_params, status, expires_at
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, 'pending', $10)
        RETURNING *
        "#,
    )
    .bind(params.tenant_id)
    .bind(res.project_id)
    .bind(res.id)
    .bind(reservation_id)
    .bind(&params.requested_by_actor)
    .bind(action_name)
    .bind(risk.as_str())
    .bind(&summary)
    .bind(&normalized)
    .bind(expires_at)
    .fetch_one(&mut *tx)
    .await?;

    let approval = map_approval_row(approval_row);
    audit_mcp_proposal(
        &mut tx,
        &params.requested_by_actor,
        &approval,
        params.requested_by_user_id,
    )
    .await?;
    tx.commit().await?;
    Ok(approval)
}

pub async fn mark_resource_provisioned(
    pool: &PgPool,
    tenant_id: Uuid,
    resource_id: Uuid,
    reservation_id: Option<Uuid>,
    cpu_cores: i32,
    memory_mib: i64,
    storage_gib: i64,
) -> Result<(), InfraError> {
    mark_resource_provisioned_with_state(
        pool,
        tenant_id,
        resource_id,
        reservation_id,
        cpu_cores,
        memory_mib,
        storage_gib,
        None,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn mark_resource_provisioned_with_state(
    pool: &PgPool,
    tenant_id: Uuid,
    resource_id: Uuid,
    reservation_id: Option<Uuid>,
    cpu_cores: i32,
    memory_mib: i64,
    storage_gib: i64,
    observed_power_state: Option<&str>,
) -> Result<(), InfraError> {
    let mut tx = pool.begin().await?;

    lock_quota_tenant(&mut tx, tenant_id).await?;
    let row = sqlx::query(
        "SELECT project_id, vmid FROM resources WHERE id = $1 AND tenant_id = $2 FOR UPDATE",
    )
    .bind(resource_id)
    .bind(tenant_id)
    .fetch_one(&mut *tx)
    .await?;
    let project_id: Uuid = row.get("project_id");
    let vmid: Option<i32> = row.get("vmid");

    sqlx::query(
        r#"
        UPDATE resources
        SET observed_state = CASE
                WHEN $3::text IS NOT NULL THEN $3::text
                WHEN alloc.exists THEN observed_state
                ELSE 'running'
            END,
            desired_state = CASE
                WHEN alloc.exists THEN desired_state
                ELSE COALESCE($3::text, 'running')
            END,
            last_error = NULL,
            updated_at = NOW()
        FROM (SELECT EXISTS (SELECT 1 FROM resource_allocations WHERE resource_id = $1)) alloc
        WHERE id = $1 AND tenant_id = $2
        "#,
    )
    .bind(resource_id)
    .bind(tenant_id)
    .bind(observed_power_state)
    .execute(&mut *tx)
    .await?;

    sqlx::query(
        r#"
        INSERT INTO resource_allocations (resource_id, tenant_id, project_id, cpu_cores, memory_mib, storage_gib, updated_at)
        VALUES ($1, $2, $3, $4, $5, $6, NOW())
        ON CONFLICT (resource_id) DO UPDATE SET
            cpu_cores = EXCLUDED.cpu_cores,
            memory_mib = EXCLUDED.memory_mib,
            storage_gib = EXCLUDED.storage_gib,
            updated_at = NOW()
        "#,
    )
    .bind(resource_id)
    .bind(tenant_id)
    .bind(project_id)
    .bind(cpu_cores)
    .bind(memory_mib)
    .bind(storage_gib)
    .execute(&mut *tx)
    .await?;

    if let Some(id) = vmid {
        sqlx::query("UPDATE vmid_allocations SET status = 'allocated' WHERE vmid = $1")
            .bind(id)
            .execute(&mut *tx)
            .await?;
    }

    if let Some(rid) = reservation_id {
        sqlx::query(
            "UPDATE quota_reservations SET status = 'committed', updated_at = NOW() WHERE id = $1 AND tenant_id = $2",
        )
        .bind(rid)
        .bind(tenant_id)
        .execute(&mut *tx)
        .await?;
    }

    tx.commit().await?;
    Ok(())
}

pub async fn get_resource_allocation(
    pool: &PgPool,
    tenant_id: Uuid,
    resource_id: Uuid,
) -> Result<Option<(i32, i64, i64)>, InfraError> {
    let row = sqlx::query_as(
        "SELECT cpu_cores, memory_mib, storage_gib FROM resource_allocations WHERE tenant_id = $1 AND resource_id = $2",
    )
    .bind(tenant_id)
    .bind(resource_id)
    .fetch_optional(pool)
    .await?;
    Ok(row)
}

/// Safely marks a never-created resource as failed and releases its VMID and quota reservation
/// only when PostgreSQL confirms no `resource_allocations` row exists.
pub async fn fail_uncreated_resource_and_release(
    pool: &PgPool,
    tenant_id: Uuid,
    resource_id: Uuid,
    reservation_id: Option<Uuid>,
    message: &str,
) -> Result<(), InfraError> {
    let mut tx = pool.begin().await?;
    lock_quota_tenant(&mut tx, tenant_id).await?;

    let already_allocated: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM resource_allocations WHERE tenant_id = $1 AND resource_id = $2)",
    )
    .bind(tenant_id)
    .bind(resource_id)
    .fetch_one(&mut *tx)
    .await?;
    if already_allocated {
        return Err(DomainError::Conflict(
            "recurso já possui alocação confirmada; cota não pode ser liberada como falha de criação"
                .to_string(),
        )
        .into());
    }

    sqlx::query(
        r#"
        UPDATE resources
        SET desired_state = 'failed',
            observed_state = 'failed',
            vmid = NULL,
            last_error = $3,
            updated_at = NOW()
        WHERE tenant_id = $1 AND id = $2
        "#,
    )
    .bind(tenant_id)
    .bind(resource_id)
    .bind(message)
    .execute(&mut *tx)
    .await?;

    sqlx::query(
        r#"
        UPDATE vmid_allocations
        SET status = 'released', resource_id = NULL
        WHERE tenant_id = $1 AND resource_id = $2 AND status = 'reserved'
        "#,
    )
    .bind(tenant_id)
    .bind(resource_id)
    .execute(&mut *tx)
    .await?;

    if let Some(rid) = reservation_id {
        sqlx::query(
            r#"
            UPDATE quota_reservations
            SET status = 'released', updated_at = NOW()
            WHERE id = $1 AND tenant_id = $2 AND status = 'active'
            "#,
        )
        .bind(rid)
        .bind(tenant_id)
        .execute(&mut *tx)
        .await?;
    }

    tx.commit().await?;
    Ok(())
}

pub async fn record_resize_failure(
    pool: &PgPool,
    tenant_id: Uuid,
    resource_id: Uuid,
    message: &str,
) -> Result<(), InfraError> {
    sqlx::query(
        "UPDATE resources SET last_error = $3, updated_at = NOW() WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant_id)
    .bind(resource_id)
    .bind(message)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn mark_resource_state(
    pool: &PgPool,
    tenant_id: Uuid,
    resource_id: Uuid,
    desired_state: &str,
    observed_state: &str,
    last_error: Option<&str>,
) -> Result<(), InfraError> {
    sqlx::query(
        r#"
        UPDATE resources
        SET desired_state = $3,
            observed_state = $4,
            last_error = $5,
            updated_at = NOW()
        WHERE id = $1 AND tenant_id = $2
        "#,
    )
    .bind(resource_id)
    .bind(tenant_id)
    .bind(desired_state)
    .bind(observed_state)
    .bind(last_error)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn mark_resource_deleted(
    pool: &PgPool,
    tenant_id: Uuid,
    resource_id: Uuid,
) -> Result<(), InfraError> {
    let mut tx = pool.begin().await?;
    let vmid: Option<i32> =
        sqlx::query("SELECT vmid FROM resources WHERE id = $1 AND tenant_id = $2 FOR UPDATE")
            .bind(resource_id)
            .bind(tenant_id)
            .fetch_optional(&mut *tx)
            .await?
            .and_then(|r| r.get("vmid"));

    sqlx::query("DELETE FROM resource_allocations WHERE resource_id = $1 AND tenant_id = $2")
        .bind(resource_id)
        .bind(tenant_id)
        .execute(&mut *tx)
        .await?;

    sqlx::query(
        r#"
        UPDATE resources
        SET desired_state = 'deleted',
            observed_state = 'deleted',
            last_error = NULL,
            updated_at = NOW()
        WHERE id = $1 AND tenant_id = $2
        "#,
    )
    .bind(resource_id)
    .bind(tenant_id)
    .execute(&mut *tx)
    .await?;

    if let Some(id) = vmid {
        sqlx::query(
            "UPDATE vmid_allocations SET status = 'released', resource_id = NULL WHERE vmid = $1",
        )
        .bind(id)
        .execute(&mut *tx)
        .await?;
    }

    sqlx::query(
        r#"
        UPDATE quota_reservations q
        SET status = 'released', updated_at = NOW()
        FROM approvals a
        WHERE a.reservation_id = q.id
          AND a.tenant_id = q.tenant_id
          AND a.tenant_id = $2
          AND a.resource_id = $1
          AND q.status = 'active'
        "#,
    )
    .bind(resource_id)
    .bind(tenant_id)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(())
}

pub async fn update_resource_ipv4(
    pool: &PgPool,
    tenant_id: Uuid,
    resource_id: Uuid,
    ipv4_address: &str,
) -> Result<(), InfraError> {
    sqlx::query(
        "UPDATE resources SET ipv4_address = $3, updated_at = NOW() WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant_id)
    .bind(resource_id)
    .bind(ipv4_address)
    .execute(pool)
    .await?;
    Ok(())
}

/// Reconciles Nightly resource rows against a connected read-only Proxmox overview:
/// updates power/node drift, discovers live IPv4 addresses, and marks externally
/// removed guests as `deleted` when their node is online and no creation is in flight.
pub async fn reconcile_resources_with_cluster(
    pool: &PgPool,
    proxmox: &crate::ProxmoxReadOnlyClient,
    overview: &nightly_domain::ClusterOverview,
    tenant_id: Uuid,
) -> Result<u64, InfraError> {
    if !matches!(
        overview.status,
        nightly_domain::ClusterConnectionStatus::Connected
    ) {
        return Ok(0);
    }

    let guests_by_vmid: std::collections::HashMap<i32, &nightly_domain::ProxmoxGuestSummary> =
        overview
            .guests
            .iter()
            .filter_map(|g| i32::try_from(g.vmid).ok().map(|id| (id, g)))
            .collect();
    let online_nodes: std::collections::HashSet<&str> = overview
        .nodes
        .iter()
        .filter(|n| n.online)
        .map(|n| n.name.as_str())
        .collect();

    let resources = list_resources(pool, tenant_id, None).await?;
    let mut updated = 0u64;

    for r in resources {
        if matches!(
            r.observed_state.as_str(),
            "cancelled" | "deleted" | "pending_approval"
        ) {
            continue;
        }
        let Some(vmid) = r.vmid else {
            continue;
        };

        if let Some(guest) = guests_by_vmid.get(&vmid) {
            if matches!(guest.status.as_str(), "running" | "stopped") {
                if r.observed_state == "failed" && guest.status == "running" {
                    sqlx::query(
                        "UPDATE resources SET observed_state = 'running', desired_state = 'running', node = $3, last_error = NULL, updated_at = NOW() WHERE tenant_id = $1 AND id = $2",
                    )
                    .bind(tenant_id)
                    .bind(r.id)
                    .bind(&guest.node)
                    .execute(pool)
                    .await?;
                    updated += 1;
                } else if matches!(r.observed_state.as_str(), "running" | "stopped")
                    && (r.observed_state != guest.status
                        || r.node.as_deref() != Some(guest.node.as_str()))
                {
                    sqlx::query(
                        "UPDATE resources SET observed_state = $3, node = $4, updated_at = NOW() WHERE tenant_id = $1 AND id = $2",
                    )
                    .bind(tenant_id)
                    .bind(r.id)
                    .bind(&guest.status)
                    .bind(&guest.node)
                    .execute(pool)
                    .await?;
                    updated += 1;
                }
            }

            if guest.status == "running"
                && let Some(ip) = proxmox
                    .fetch_guest_ipv4(&guest.node, &r.resource_type, vmid)
                    .await
                && r.ipv4_address.as_deref() != Some(ip.as_str())
            {
                update_resource_ipv4(pool, tenant_id, r.id, &ip).await?;
                updated += 1;
            }
        } else {
            let node_online = r.node.as_deref().is_some_and(|n| online_nodes.contains(n));
            if !node_online {
                continue;
            }
            let creation_in_flight: bool = sqlx::query_scalar(
                r#"
                SELECT EXISTS (
                    SELECT 1 FROM approvals a
                    LEFT JOIN tasks t ON t.tenant_id = a.tenant_id AND t.idempotency_key = 'approval-exec-' || a.id::text
                    WHERE a.tenant_id = $1 AND a.resource_id = $2
                      AND a.action_name IN ('create_lxc', 'create_vm')
                      AND (
                          a.status = 'pending'
                          OR (a.status = 'approved' AND (t.id IS NULL OR t.status IN ('queued', 'running')))
                      )
                )
                "#,
            )
            .bind(tenant_id)
            .bind(r.id)
            .fetch_one(pool)
            .await?;
            if creation_in_flight {
                continue;
            }

            mark_resource_deleted(pool, tenant_id, r.id).await?;
            let _ = crate::db::audit::record_audit_event(
                pool,
                crate::db::audit::NewAuditEvent {
                    tenant_id: Some(tenant_id),
                    project_id: Some(r.project_id),
                    resource_id: Some(r.id),
                    task_id: None,
                    approval_id: None,
                    actor_kind: "system",
                    actor_id: "nightly-proxmox-sync",
                    action: "resource_deleted_externally_in_proxmox",
                    policy_decision: "allowed",
                    correlation_id: &r.id.to_string(),
                    payload: serde_json::json!({ "vmid": vmid, "name": r.name }),
                    outcome: "reconciled",
                },
            )
            .await;
            updated += 1;
        }
    }

    Ok(updated)
}

pub async fn record_tofu_state_version(
    pool: &PgPool,
    tenant_id: Uuid,
    resource_id: Uuid,
    workspace: &str,
    action: &str,
    state_json: &serde_json::Value,
) -> Result<(), InfraError> {
    sqlx::query(
        r#"
        INSERT INTO tofu_state_versions (tenant_id, resource_id, workspace, action, state_json)
        VALUES ($1, $2, $3, $4, $5)
        "#,
    )
    .bind(tenant_id)
    .bind(resource_id)
    .bind(workspace)
    .bind(action)
    .bind(state_json)
    .execute(pool)
    .await?;
    Ok(())
}
