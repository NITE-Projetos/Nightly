use chrono::{Duration, Utc};
use nightly_domain::{ApprovalRecord, DomainError, ManagedResource, QuotaDelta, ResourceType};
use sqlx::{PgPool, Row, postgres::PgRow};
use uuid::Uuid;

use crate::db::{
    approvals::map_approval_row, quotas::get_tenant_quota_summary_in_tx, vmid::allocate_next_vmid,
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

    let mut tx = pool.begin().await?;

    // 1. Deterministic lock ordering: tenant -> project
    let tenant_exists = sqlx::query("SELECT id FROM tenants WHERE id = $1 FOR UPDATE")
        .bind(params.tenant_id)
        .fetch_optional(&mut *tx)
        .await?;
    if tenant_exists.is_none() {
        return Err(DomainError::NotFound("tenant not found".to_string()).into());
    }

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

    // 2. Enforce effective quota and reserve delta
    let summary = get_tenant_quota_summary_in_tx(
        &mut tx,
        params.tenant_id,
        params.requested_by_user_id,
        Some(params.project_id),
    )
    .await?;

    let delta = QuotaDelta {
        cpu_cores: params.cpu_cores,
        memory_mib: params.memory_mib,
        storage_gib: params.storage_gib,
        vms: i32::from(params.resource_type == ResourceType::Vm),
        lxcs: i32::from(params.resource_type == ResourceType::Lxc),
    };
    nightly_policy::evaluate_reservation(
        &summary.limits,
        &summary.allocated,
        &summary.reserved,
        &delta,
    )?;

    let operation_key = format!("create-res-{}", Uuid::new_v4());
    let expires_at = Utc::now() + Duration::minutes(60);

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
    .bind(params.tenant_id)
    .bind(params.project_id)
    .bind(params.requested_by_user_id)
    .bind(&operation_key)
    .bind(params.resource_type.as_str())
    .bind(delta.cpu_cores)
    .bind(delta.memory_mib)
    .bind(delta.storage_gib)
    .bind(delta.vms)
    .bind(delta.lxcs)
    .bind(expires_at)
    .fetch_one(&mut *tx)
    .await?
    .get("id");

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

    tx.commit().await?;

    let resource = get_resource(pool, params.tenant_id, resource_id)
        .await?
        .ok_or_else(|| DomainError::Internal("created resource missing".to_string()))?;

    Ok(ProposedResourceOutcome {
        resource,
        approval: map_approval_row(approval_row),
    })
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

    let res_row = sqlx::query(
        r#"
        SELECT
            r.id, r.tenant_id, r.project_id, r.name, r.resource_type, r.vmid, r.node,
            r.template, r.os_type, r.storage_pool, r.bridge,
            COALESCE(a.cpu_cores, 0)::INT AS cpu_cores,
            COALESCE(a.memory_mib, 0)::BIGINT AS memory_mib,
            COALESCE(a.storage_gib, 0)::BIGINT AS storage_gib,
            r.desired_state, r.observed_state, r.tofu_state_key,
            r.ipv4_address, r.domain, r.last_error, r.created_at, r.updated_at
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

    let summary = match action_name {
        "resize_resource" => {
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
                let summary_q = get_tenant_quota_summary_in_tx(
                    &mut tx,
                    params.tenant_id,
                    params.requested_by_user_id,
                    Some(res.project_id),
                )
                .await?;
                nightly_policy::evaluate_reservation(
                    &summary_q.limits,
                    &summary_q.allocated,
                    &summary_q.reserved,
                    &QuotaDelta {
                        cpu_cores: d_cpu,
                        memory_mib: d_mem,
                        storage_gib: d_disk,
                        vms: 0,
                        lxcs: 0,
                    },
                )?;
                let op_key = format!("resize-res-{}", Uuid::new_v4());
                let rid: Uuid = sqlx::query(
                    r#"
                    INSERT INTO quota_reservations (
                        tenant_id, project_id, user_id, operation_key, resource_type,
                        delta_cpu_cores, delta_memory_mib, delta_storage_gib, delta_vms, delta_lxcs,
                        status, expires_at
                    )
                    VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 0, 0, 'active', $9)
                    RETURNING id
                    "#,
                )
                .bind(params.tenant_id)
                .bind(res.project_id)
                .bind(params.requested_by_user_id)
                .bind(&op_key)
                .bind(&res.resource_type)
                .bind(d_cpu)
                .bind(d_mem)
                .bind(d_disk)
                .bind(expires_at)
                .fetch_one(&mut *tx)
                .await?
                .get("id");
                reservation_id = Some(rid);
            }

            normalized["cpu_cores"] = serde_json::json!(cpu);
            normalized["memory_mib"] = serde_json::json!(mem);
            normalized["storage_gib"] = serde_json::json!(disk);
            normalized["template"] = serde_json::json!(res.template);
            normalized["os_type"] = serde_json::json!(res.os_type);
            normalized["storage_pool"] = serde_json::json!(res.storage_pool);
            normalized["bridge"] = serde_json::json!(res.bridge);
            normalized["ipv4_cidr"] =
                serde_json::json!(res.ipv4_address.unwrap_or_else(|| "dhcp".to_string()));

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

    tx.commit().await?;
    Ok(map_approval_row(approval_row))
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
    let mut tx = pool.begin().await?;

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

    sqlx::query(
        r#"
        UPDATE resources
        SET observed_state = 'running',
            desired_state = 'running',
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
        sqlx::query("UPDATE vmid_allocations SET status = 'released' WHERE vmid = $1")
            .bind(id)
            .execute(&mut *tx)
            .await?;
    }

    tx.commit().await?;
    Ok(())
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
