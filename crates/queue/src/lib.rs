use std::time::Duration;

use apalis::prelude::*;
use apalis_postgres::{Config as ApalisConfig, PostgresStorage};
use async_trait::async_trait;
use nightly_infrastructure::{
    GuestInspection, OpenTofuRunner, ProxmoxProvisionClient, ProxmoxReadOnlyClient,
    RemoteGuestState, TofuResourceSpec,
    db::{
        approvals::{get_approval, save_approval_plan_output},
        audit::{NewAuditEvent, record_audit_event},
        quotas::release_reservation,
        resources::{
            fail_uncreated_resource_and_release, get_resource_allocation, mark_resource_deleted,
            mark_resource_provisioned, mark_resource_provisioned_with_state, mark_resource_state,
            record_resize_failure, record_tofu_state_version,
        },
        tasks::{
            append_task_progress, map_task_row, mark_task_failed, mark_task_reconciliation_pending,
            mark_task_running, mark_task_succeeded, recover_stale_tasks, save_task_checkpoint,
        },
    },
    state_has_managed_resources,
};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use thiserror::Error;
use uuid::Uuid;

pub const DEFAULT_QUEUE_NAME: &str = "nightly-tasks";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PlatformJob {
    SyncClusterInventory {
        task_id: Uuid,
        tenant_id: Uuid,
    },
    ValidateQuotaReservation {
        task_id: Uuid,
        tenant_id: Uuid,
        project_id: Uuid,
        reservation_id: Uuid,
        dry_run: bool,
    },
    GenerateApprovalPlan {
        task_id: Uuid,
        tenant_id: Uuid,
        approval_id: Uuid,
    },
    ExecuteApprovedAction {
        task_id: Uuid,
        tenant_id: Uuid,
        approval_id: Uuid,
    },
}

impl PlatformJob {
    pub fn task_id(&self) -> Uuid {
        match self {
            PlatformJob::SyncClusterInventory { task_id, .. }
            | PlatformJob::ValidateQuotaReservation { task_id, .. }
            | PlatformJob::GenerateApprovalPlan { task_id, .. }
            | PlatformJob::ExecuteApprovedAction { task_id, .. } => *task_id,
        }
    }

    pub fn tenant_id(&self) -> Uuid {
        match self {
            PlatformJob::SyncClusterInventory { tenant_id, .. }
            | PlatformJob::ValidateQuotaReservation { tenant_id, .. }
            | PlatformJob::GenerateApprovalPlan { tenant_id, .. }
            | PlatformJob::ExecuteApprovedAction { tenant_id, .. } => *tenant_id,
        }
    }

    pub fn action_label(&self) -> &'static str {
        match self {
            PlatformJob::SyncClusterInventory { .. } => "sync_cluster_inventory",
            PlatformJob::ValidateQuotaReservation { .. } => "validate_quota_reservation",
            PlatformJob::GenerateApprovalPlan { .. } => "generate_approval_plan",
            PlatformJob::ExecuteApprovedAction { .. } => "execute_approved_action",
        }
    }
}

#[derive(Debug, Error)]
pub enum QueueError {
    #[error("apalis storage error: {0}")]
    Apalis(String),
    #[error("infrastructure error: {0}")]
    Infra(#[from] nightly_infrastructure::InfraError),
    #[error("approval guard rejected execution: {0}")]
    Unapproved(String),
}

#[async_trait]
pub trait TaskQueue: Send + Sync {
    async fn enqueue(&self, job: PlatformJob, idempotency_key: &str) -> Result<(), QueueError>;
}

#[derive(Clone)]
pub struct ApalisPostgresQueue {
    storage: PostgresStorage<PlatformJob>,
}

impl ApalisPostgresQueue {
    pub async fn setup(pool: &PgPool) -> Result<(), QueueError> {
        PostgresStorage::setup(pool)
            .await
            .map_err(|err| QueueError::Apalis(err.to_string()))
    }

    pub fn new(pool: &PgPool) -> Self {
        let cfg = ApalisConfig::default()
            .queue(DEFAULT_QUEUE_NAME)
            .batch_size(16)
            .heartbeat_interval(Duration::from_secs(2))
            .missed_heartbeats(15);
        let storage = PostgresStorage::new(pool).with_config(cfg);
        Self { storage }
    }

    pub fn storage(&self) -> PostgresStorage<PlatformJob> {
        self.storage.clone()
    }
}

#[async_trait]
impl TaskQueue for ApalisPostgresQueue {
    async fn enqueue(&self, job: PlatformJob, idempotency_key: &str) -> Result<(), QueueError> {
        let mut backend = self.storage.clone();
        let task = TaskBuilder::new(job)
            .idempotency_key(idempotency_key)
            .max_attempts(3)
            .build();
        backend
            .push_task(task)
            .await
            .map_err(|err| QueueError::Apalis(err.to_string()))?;
        Ok(())
    }
}

#[derive(Clone)]
pub struct WorkerDependencies {
    pub pool: PgPool,
    pub proxmox: ProxmoxReadOnlyClient,
    pub proxmox_provision: ProxmoxProvisionClient,
    pub tofu: OpenTofuRunner,
}

fn spec_from_approval(
    approval: &nightly_domain::ApprovalRecord,
) -> Result<TofuResourceSpec, QueueError> {
    let p = &approval.normalized_params;
    let resource_id = approval
        .resource_id
        .or_else(|| {
            p["resource_id"]
                .as_str()
                .and_then(|s| Uuid::parse_str(s).ok())
        })
        .ok_or_else(|| QueueError::Unapproved("approval sem resource_id".to_string()))?;
    let project_id = approval
        .project_id
        .or_else(|| {
            p["project_id"]
                .as_str()
                .and_then(|s| Uuid::parse_str(s).ok())
        })
        .ok_or_else(|| QueueError::Unapproved("approval sem project_id".to_string()))?;

    Ok(TofuResourceSpec {
        resource_id,
        tenant_id: approval.tenant_id,
        project_id,
        resource_type: p["resource_type"].as_str().unwrap_or("lxc").to_string(),
        workspace: p["workspace"]
            .as_str()
            .unwrap_or(&format!("ws_{}", resource_id.simple()))
            .to_string(),
        vmid: p["vmid"]
            .as_i64()
            .and_then(|id| i32::try_from(id).ok())
            .filter(|id| *id >= 100)
            .ok_or_else(|| QueueError::Unapproved("VMID inválido".into()))?,
        hostname: p["hostname"]
            .as_str()
            .unwrap_or("nightly-guest")
            .to_string(),
        node: p["node"].as_str().unwrap_or("datacenter01").to_string(),
        template: p["template"].as_str().unwrap_or_default().to_string(),
        os_type: p["os_type"].as_str().unwrap_or("debian").to_string(),
        storage_pool: p["storage_pool"]
            .as_str()
            .unwrap_or("local-zfs")
            .to_string(),
        bridge: p["bridge"].as_str().unwrap_or("vmbr0").to_string(),
        ipv4_cidr: p["ipv4_cidr"].as_str().unwrap_or("dhcp").to_string(),
        ssh_public_key: p["ssh_public_key"].as_str().map(str::to_string),
        ssh_username: p["ssh_username"].as_str().map(str::to_string),
        cpu_cores: p["cpu_cores"].as_i64().unwrap_or(1) as i32,
        memory_mib: p["memory_mib"].as_i64().unwrap_or(512),
        storage_gib: p["storage_gib"].as_i64().unwrap_or(8),
    })
}

async fn process_job(job: PlatformJob, deps: Data<WorkerDependencies>) -> Result<(), BoxDynError> {
    let task_id = job.task_id();
    let tenant_id = job.tenant_id();

    if let Err(err) = execute_job(&job, &deps).await {
        let external = match &job {
            PlatformJob::ExecuteApprovedAction { approval_id, .. } => {
                get_approval(&deps.pool, tenant_id, *approval_id)
                    .await?
                    .is_some_and(|a| {
                        nightly_infrastructure::db::external_guests::is_external_action(
                            &a.action_name,
                        )
                    })
            }
            _ => false,
        };
        let msg = if external {
            format!(
                "{err}. Confira o estado no Proxmox antes de criar outra proposta externa; nenhuma repetição automática."
            )
        } else {
            err.to_string()
        };
        if !external
            && matches!(job, PlatformJob::ExecuteApprovedAction { .. })
            && !execution_failure_is_confirmed_absent(&deps.pool, task_id, tenant_id).await?
        {
            let _ = mark_task_reconciliation_pending(&deps.pool, task_id, tenant_id, &msg).await;
        } else {
            let _ = mark_task_failed(&deps.pool, task_id, tenant_id, &msg).await;
        }
        let _ = record_audit_event(
            &deps.pool,
            NewAuditEvent {
                tenant_id: Some(tenant_id),
                project_id: match &job {
                    PlatformJob::ValidateQuotaReservation { project_id, .. } => Some(*project_id),
                    _ => None,
                },
                resource_id: None,
                task_id: Some(task_id),
                approval_id: match &job {
                    PlatformJob::GenerateApprovalPlan { approval_id, .. }
                    | PlatformJob::ExecuteApprovedAction { approval_id, .. } => Some(*approval_id),
                    _ => None,
                },
                actor_kind: "system",
                actor_id: "nightly-worker",
                action: job.action_label(),
                policy_decision: "error",
                correlation_id: &task_id.to_string(),
                payload: serde_json::json!({ "error": msg }),
                outcome: "failed",
            },
        )
        .await;
        if external {
            // A lost response could mean the power request already took effect.
            // Do not let Apalis automatically replay an external power action.
            return Ok(());
        }
        return Err(err.into());
    }

    Ok(())
}

async fn execution_failure_is_confirmed_absent(
    pool: &PgPool,
    task_id: Uuid,
    tenant_id: Uuid,
) -> Result<bool, QueueError> {
    let confirmed: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM tasks t
         JOIN approvals a ON a.id::text = t.payload->>'approval_id' AND a.tenant_id = t.tenant_id
         JOIN resources r ON r.id = a.resource_id AND r.tenant_id = t.tenant_id
         JOIN quota_reservations q ON q.id = a.reservation_id AND q.tenant_id = t.tenant_id
         WHERE t.id = $1 AND t.tenant_id = $2 AND t.task_type = 'execute_approved_action'
           AND a.action_name IN ('create_lxc', 'create_vm')
           AND r.observed_state = 'failed' AND r.vmid IS NULL AND q.status = 'released')",
    )
    .bind(task_id)
    .bind(tenant_id)
    .fetch_one(pool)
    .await
    .map_err(nightly_infrastructure::InfraError::from)?;
    Ok(confirmed)
}

/// Hard safety gate: refuses any Proxmox mutation or OpenTofu apply/destroy unless
/// PostgreSQL confirms a human decision (`status == "approved" && decided_by.is_some()`).
pub async fn verify_human_approval_guard(
    pool: &PgPool,
    tenant_id: Uuid,
    approval_id: Uuid,
) -> Result<nightly_domain::ApprovalRecord, QueueError> {
    let approval = get_approval(pool, tenant_id, approval_id)
        .await?
        .ok_or_else(|| QueueError::Unapproved("aprovação não encontrada".to_string()))?;

    if approval.status != "approved" || approval.decided_by.is_none() {
        return Err(QueueError::Unapproved(format!(
            "execução bloqueada: status='{}', decided_by={:?}",
            approval.status, approval.decided_by
        )));
    }
    Ok(approval)
}

enum TargetLock<'a> {
    AlreadySucceeded,
    Acquired {
        _guard: sqlx::Transaction<'a, sqlx::Postgres>,
        task: Box<nightly_domain::TaskRecord>,
    },
}

fn dimensions_match(remote: &RemoteGuestState, cpu: i32, mem: i64, disk: i64) -> bool {
    remote.cpu_cores == Some(cpu)
        && remote.memory_mib == Some(mem)
        && remote.storage_gib.unwrap_or(disk) == disk
}

fn create_dimensions_match(remote: &RemoteGuestState, spec: &TofuResourceSpec) -> bool {
    remote.cpu_cores == Some(spec.cpu_cores)
        && remote.memory_mib == Some(spec.memory_mib)
        && remote
            .storage_gib
            .is_none_or(|actual| actual == spec.storage_gib)
}

async fn lock_execution_target<'a>(
    pool: &'a PgPool,
    spec: &TofuResourceSpec,
    task_id: Uuid,
    approval_id: Uuid,
    action_name: &str,
) -> Result<TargetLock<'a>, QueueError> {
    let mut guard = pool
        .begin()
        .await
        .map_err(nightly_infrastructure::InfraError::from)?;
    sqlx::query("SELECT pg_advisory_xact_lock(77002,$1)")
        .bind(spec.vmid)
        .execute(&mut *guard)
        .await
        .map_err(nightly_infrastructure::InfraError::from)?;

    let task_row = sqlx::query("SELECT * FROM tasks WHERE id=$1 AND tenant_id=$2")
        .bind(task_id)
        .bind(spec.tenant_id)
        .fetch_optional(&mut *guard)
        .await
        .map_err(nightly_infrastructure::InfraError::from)?
        .ok_or_else(|| QueueError::Unapproved("tarefa de execução não encontrada".into()))?;
    let task = map_task_row(task_row);

    if task.status == "succeeded" {
        return Ok(TargetLock::AlreadySucceeded);
    }

    let creating = matches!(action_name, "create_lxc" | "create_vm");
    let deleting = action_name == "delete_resource";

    let valid: bool = if deleting {
        sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM resources r
             JOIN tasks t ON t.tenant_id=r.tenant_id AND t.project_id=r.project_id
             WHERE r.id=$1 AND r.tenant_id=$2 AND r.project_id=$3 AND r.vmid=$4 AND r.node=$5
               AND r.resource_type=$6 AND r.tofu_state_key=$7
               AND t.id=$8 AND t.payload->>'approval_id'=$9 AND t.task_type='execute_approved_action'
               AND t.status IN ('queued','running','failed')
               AND ((r.observed_state='deleted' AND t.started_at IS NOT NULL)
                    OR (r.observed_state NOT IN ('deleted','cancelled','pending_approval')
                        AND EXISTS (SELECT 1 FROM vmid_allocations v
                                    WHERE v.resource_id=r.id AND v.tenant_id=r.tenant_id
                                      AND v.vmid=r.vmid AND v.resource_type=r.resource_type
                                      AND v.status IN ('allocated','reserved')))))",
        )
        .bind(spec.resource_id)
        .bind(spec.tenant_id)
        .bind(spec.project_id)
        .bind(spec.vmid)
        .bind(&spec.node)
        .bind(&spec.resource_type)
        .bind(&spec.workspace)
        .bind(task_id)
        .bind(approval_id.to_string())
        .fetch_one(&mut *guard)
        .await
        .map_err(nightly_infrastructure::InfraError::from)?
    } else if creating {
        sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM resources r
             JOIN vmid_allocations v ON v.resource_id=r.id AND v.tenant_id=r.tenant_id AND v.vmid=r.vmid AND v.resource_type=r.resource_type
             JOIN tasks t ON t.tenant_id=r.tenant_id AND t.project_id=r.project_id
             WHERE r.id=$1 AND r.tenant_id=$2 AND r.project_id=$3 AND r.vmid=$4 AND r.node=$5
               AND r.resource_type=$6 AND r.tofu_state_key=$7
               AND t.id=$8 AND t.payload->>'approval_id'=$9 AND t.task_type='execute_approved_action'
               AND t.status IN ('queued','running','failed')
               AND r.observed_state NOT IN ('deleted','cancelled')
               AND (v.status='reserved' OR (v.status='allocated' AND t.started_at IS NOT NULL)))",
        )
        .bind(spec.resource_id)
        .bind(spec.tenant_id)
        .bind(spec.project_id)
        .bind(spec.vmid)
        .bind(&spec.node)
        .bind(&spec.resource_type)
        .bind(&spec.workspace)
        .bind(task_id)
        .bind(approval_id.to_string())
        .fetch_one(&mut *guard)
        .await
        .map_err(nightly_infrastructure::InfraError::from)?
    } else {
        sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM resources r
             JOIN vmid_allocations v ON v.resource_id=r.id AND v.tenant_id=r.tenant_id AND v.vmid=r.vmid AND v.resource_type=r.resource_type
             JOIN tasks t ON t.tenant_id=r.tenant_id AND t.project_id=r.project_id
             WHERE r.id=$1 AND r.tenant_id=$2 AND r.project_id=$3 AND r.vmid=$4 AND r.node=$5
               AND r.resource_type=$6 AND r.tofu_state_key=$7 AND v.status='allocated'
               AND t.id=$8 AND t.payload->>'approval_id'=$9 AND t.task_type='execute_approved_action'
               AND t.status IN ('queued','running','failed')
               AND r.observed_state NOT IN ('deleted','cancelled','pending_approval'))",
        )
        .bind(spec.resource_id)
        .bind(spec.tenant_id)
        .bind(spec.project_id)
        .bind(spec.vmid)
        .bind(&spec.node)
        .bind(&spec.resource_type)
        .bind(&spec.workspace)
        .bind(task_id)
        .bind(approval_id.to_string())
        .fetch_one(&mut *guard)
        .await
        .map_err(nightly_infrastructure::InfraError::from)?
    };
    if !valid {
        return Err(QueueError::Unapproved(
            "tarefa, recurso ou alocação VMID divergente".into(),
        ));
    }
    Ok(TargetLock::Acquired {
        _guard: guard,
        task: Box::new(task),
    })
}

async fn execute_job(job: &PlatformJob, deps: &WorkerDependencies) -> Result<(), QueueError> {
    match job {
        PlatformJob::SyncClusterInventory { task_id, tenant_id } => {
            mark_task_running(
                &deps.pool,
                *task_id,
                *tenant_id,
                15,
                "Consultando cluster Proxmox em modo somente-leitura (GET)...",
            )
            .await?;

            let overview = deps.proxmox.refresh().await;
            let status_label = format!("{:?}", overview.status).to_lowercase();
            let reconciled_resources =
                nightly_infrastructure::db::resources::reconcile_resources_with_cluster(
                    &deps.pool,
                    &deps.proxmox,
                    &overview,
                    *tenant_id,
                )
                .await?;

            append_task_progress(
                &deps.pool,
                *task_id,
                *tenant_id,
                75,
                &format!(
                    "Snapshot obtido: status={status_label}, nós={}, guests={}, reconciliados={reconciled_resources}.",
                    overview.nodes.len(),
                    overview.guests.len()
                ),
            )
            .await?;

            let result = serde_json::json!({
                "status": status_label,
                "active_endpoint": overview.active_endpoint,
                "cluster_name": overview.cluster_name,
                "pve_version": overview.pve_version,
                "quorate": overview.quorate,
                "nodes_count": overview.nodes.len(),
                "guests_count": overview.guests.len(),
                "storages_count": overview.storages.len(),
                "reconciled_resources": reconciled_resources,
                "message": overview.message,
            });

            mark_task_succeeded(
                &deps.pool,
                *task_id,
                *tenant_id,
                &result,
                "Inventário somente-leitura sincronizado com sucesso.",
            )
            .await?;

            record_audit_event(
                &deps.pool,
                NewAuditEvent {
                    tenant_id: Some(*tenant_id),
                    project_id: None,
                    resource_id: None,
                    task_id: Some(*task_id),
                    approval_id: None,
                    actor_kind: "system",
                    actor_id: "nightly-worker",
                    action: "sync_cluster_inventory",
                    policy_decision: "allowed",
                    correlation_id: &task_id.to_string(),
                    payload: result,
                    outcome: "succeeded",
                },
            )
            .await?;
        }
        PlatformJob::ValidateQuotaReservation {
            task_id,
            tenant_id,
            project_id,
            reservation_id,
            dry_run,
        } => {
            mark_task_running(
                &deps.pool,
                *task_id,
                *tenant_id,
                25,
                "Validando reserva transacional de cotas...",
            )
            .await?;

            if *dry_run {
                release_reservation(&deps.pool, *tenant_id, *reservation_id).await?;
            }

            let result = serde_json::json!({
                "reservation_id": reservation_id,
                "project_id": project_id,
                "dry_run": dry_run,
                "released": dry_run,
            });

            mark_task_succeeded(
                &deps.pool,
                *task_id,
                *tenant_id,
                &result,
                if *dry_run {
                    "Simulação concluída: reserva validada e liberada automaticamente."
                } else {
                    "Reserva validada e mantida."
                },
            )
            .await?;

            record_audit_event(
                &deps.pool,
                NewAuditEvent {
                    tenant_id: Some(*tenant_id),
                    project_id: Some(*project_id),
                    resource_id: None,
                    task_id: Some(*task_id),
                    approval_id: None,
                    actor_kind: "system",
                    actor_id: "nightly-worker",
                    action: "validate_quota_reservation",
                    policy_decision: "allowed",
                    correlation_id: &task_id.to_string(),
                    payload: result,
                    outcome: "succeeded",
                },
            )
            .await?;
        }
        PlatformJob::GenerateApprovalPlan {
            task_id,
            tenant_id,
            approval_id,
        } => {
            mark_task_running(
                &deps.pool,
                *task_id,
                *tenant_id,
                20,
                "Gerando prévia OpenTofu (tofu plan)...",
            )
            .await?;

            let approval = get_approval(&deps.pool, *tenant_id, *approval_id)
                .await?
                .ok_or_else(|| QueueError::Unapproved("aprovação não encontrada".to_string()))?;
            if approval.status != "pending" || approval.plan_task_id != Some(*task_id) {
                return Err(QueueError::Unapproved(
                    "esta tarefa não corresponde ao plano pendente de revisão".to_string(),
                ));
            }
            let spec = spec_from_approval(&approval)?;

            if approval.action_name == "create_vm"
                && let Some(raw) = spec.template.strip_prefix("vm-template:")
            {
                let template_vmid = raw
                    .parse::<i32>()
                    .map_err(|_| QueueError::Unapproved("VMID do template inválido".into()))?;
                deps.proxmox_provision
                    .verify_vm_template(&spec.node, template_vmid)
                    .await?;
            }

            let plan_text = if approval.action_name == "delete_resource" {
                deps.tofu
                    .plan_destroy(&deps.pool, &deps.proxmox_provision, &spec, *task_id)
                    .await?
            } else {
                deps.tofu
                    .plan(&deps.pool, &deps.proxmox_provision, &spec, *task_id)
                    .await?
            };
            save_approval_plan_output(&deps.pool, *tenant_id, *approval_id, *task_id, &plan_text)
                .await?;

            let result = serde_json::json!({
                "approval_id": approval_id,
                "plan_bytes": plan_text.len(),
            });
            mark_task_succeeded(
                &deps.pool,
                *task_id,
                *tenant_id,
                &result,
                "Plano OpenTofu salvo na aprovação para revisão humana.",
            )
            .await?;
        }
        PlatformJob::ExecuteApprovedAction {
            task_id,
            tenant_id,
            approval_id,
        } => {
            let approval =
                verify_human_approval_guard(&deps.pool, *tenant_id, *approval_id).await?;
            if nightly_infrastructure::db::external_guests::is_external_action(
                &approval.action_name,
            ) {
                return execute_external_power(deps, *task_id, &approval).await;
            }
            let spec = spec_from_approval(&approval)?;

            let locked = lock_execution_target(
                &deps.pool,
                &spec,
                *task_id,
                *approval_id,
                &approval.action_name,
            )
            .await?;
            let (_vmid_guard, task_prior) = match locked {
                TargetLock::AlreadySucceeded => return Ok(()),
                TargetLock::Acquired { _guard, task } => (_guard, task),
            };
            let was_interrupted = task_prior.started_at.is_some() || task_prior.attempts > 0;

            mark_task_running(
                &deps.pool,
                *task_id,
                *tenant_id,
                10,
                if was_interrupted {
                    "Retomando tarefa interrompida: conferindo estado remoto antes de repetir ação..."
                } else {
                    "Validando aprovação humana e estado remoto no PostgreSQL/Proxmox..."
                },
            )
            .await?;

            append_task_progress(
                &deps.pool,
                *task_id,
                *tenant_id,
                30,
                &format!(
                    "Conferindo estado para '{}' aprovado...",
                    approval.action_name
                ),
            )
            .await?;

            let mut result = match approval.action_name.as_str() {
                "create_lxc" | "create_vm" => {
                    execute_create_with_reconciliation(deps, *task_id, *tenant_id, &approval, &spec)
                        .await?
                }
                "resize_resource" => {
                    execute_resize_with_reconciliation(
                        deps,
                        *task_id,
                        *tenant_id,
                        &approval,
                        &spec,
                        was_interrupted,
                    )
                    .await?
                }
                "start_resource" | "shutdown_resource" | "restart_resource" => {
                    execute_power_with_reconciliation(
                        deps,
                        *task_id,
                        *tenant_id,
                        &approval,
                        &spec,
                        &task_prior,
                    )
                    .await?
                }
                "delete_resource" => {
                    execute_delete_with_reconciliation(deps, *task_id, *tenant_id, &approval, &spec)
                        .await?
                }
                other => {
                    return Err(QueueError::Unapproved(format!(
                        "ação desconhecida na aprovação: {other}"
                    )));
                }
            };

            let should_poll_ip = matches!(
                approval.action_name.as_str(),
                "create_lxc" | "create_vm" | "start_resource" | "restart_resource"
            );
            if should_poll_ip
                && let Some(ip) = poll_and_store_guest_ipv4(deps, *tenant_id, &spec).await
                && let Some(obj) = result.as_object_mut()
            {
                obj.insert("ipv4_address".to_string(), serde_json::json!(ip));
            }

            mark_task_succeeded(
                &deps.pool,
                *task_id,
                *tenant_id,
                &result,
                if result["reconciled"] == serde_json::json!(true) {
                    "Operação reconciliada com o estado remoto sem repetir alteração."
                } else {
                    "Operação aprovada executada com sucesso."
                },
            )
            .await?;

            record_audit_event(
                &deps.pool,
                NewAuditEvent {
                    tenant_id: Some(*tenant_id),
                    project_id: approval.project_id,
                    resource_id: approval.resource_id,
                    task_id: Some(*task_id),
                    approval_id: Some(*approval_id),
                    actor_kind: "system",
                    actor_id: "nightly-worker",
                    action: &approval.action_name,
                    policy_decision: "approved_human_executed",
                    correlation_id: &approval_id.to_string(),
                    payload: result,
                    outcome: "succeeded",
                },
            )
            .await?;
        }
    }
    Ok(())
}

/// External guests are not OpenTofu resources. This path cannot import, resize,
/// delete, allocate or release any project resources or quota.
async fn execute_external_power(
    deps: &WorkerDependencies,
    task_id: Uuid,
    approval: &nightly_domain::ApprovalRecord,
) -> Result<(), QueueError> {
    use nightly_infrastructure::{
        db::external_guests as external, proxmox_lifecycle::ExternalGuestTarget,
    };
    let tenant = approval.tenant_id;
    let target: ExternalGuestTarget = serde_json::from_value(approval.normalized_params.clone())
        .map_err(|_| QueueError::Unapproved("alvo externo inválido".into()))?;
    target.validate()?;
    if approval.project_id.is_some()
        || approval.resource_id.is_some()
        || approval.reservation_id.is_some()
    {
        return Err(QueueError::Unapproved(
            "aprovação externa vinculada a projeto/recurso".into(),
        ));
    }
    let mut guard = external::lock_external(&deps.pool, target.vmid).await?;
    let task = nightly_infrastructure::db::tasks::get_task(&deps.pool, tenant, task_id)
        .await?
        .ok_or_else(|| QueueError::Unapproved("tarefa externa indisponível".into()))?;
    if task.status == "succeeded" {
        return Ok(());
    }
    if task.project_id.is_some()
        || task.task_type != "execute_approved_action"
        || task.requested_by != approval.decided_by
        || task.payload["approval_id"].as_str() != Some(approval.id.to_string().as_str())
        || task.payload["action_name"].as_str() != Some(approval.action_name.as_str())
        || !matches!(task.status.as_str(), "queued" | "running" | "failed")
    {
        return Err(QueueError::Unapproved("tarefa externa divergente".into()));
    }
    let (action, desired) = match approval.action_name.as_str() {
        external::START => ("start", "running"),
        external::SHUTDOWN => ("shutdown", "stopped"),
        external::RESTART => ("restart", "running"),
        _ => return Err(QueueError::Unapproved("ação externa desconhecida".into())),
    };
    let prior = task.result.as_ref();
    let existing =
        prior.and_then(|r| Some((r["endpoint"].as_str()?, r["in_flight_upid"].as_str()?)));
    if let Some((endpoint, upid)) = existing {
        // Only observe an already-dispatched Proxmox task; never resubmit it.
        if !deps
            .proxmox_provision
            .config()
            .urls
            .iter()
            .any(|u| u.as_str() == endpoint)
        {
            return Err(QueueError::Unapproved(
                "endpoint de checkpoint externo inválido".into(),
            ));
        }
        deps.proxmox_provision
            .wait_for_upid_at(endpoint, &target.node, upid, Duration::from_secs(120))
            .await?;
    } else {
        if task.started_at.is_some() || task.attempts > 0 {
            return Err(QueueError::Unapproved(
                "execução anterior incerta; confira o Proxmox antes de repropor".into(),
            ));
        }
        let requester = approval
            .requested_by_actor
            .strip_prefix("mcp:")
            .and_then(|id| Uuid::parse_str(id).ok())
            .ok_or_else(|| QueueError::Unapproved("solicitante externo inválido".into()))?;
        let decider = approval
            .decided_by
            .ok_or_else(|| QueueError::Unapproved("aprovação humana ausente".into()))?;
        if approval.expires_at <= chrono::Utc::now()
            || !external::active_nite_admin(&deps.pool, tenant, requester).await?
            || !external::active_nite_admin(&deps.pool, tenant, decider).await?
        {
            return Err(QueueError::Unapproved(
                "aprovação expirada ou administrador não autorizado".into(),
            ));
        }
        external::require_unmanaged(&mut guard, target.vmid).await?;
        mark_task_running(
            &deps.pool,
            task_id,
            tenant,
            20,
            "Verificando identidade do guest externo aprovado...",
        )
        .await?;
        let (base, upid) = deps
            .proxmox_provision
            .external_guest_power_action(&target, action)
            .await?;
        save_task_checkpoint(
            &deps.pool,
            task_id,
            tenant,
            &serde_json::json!({
                "endpoint":base.as_str(),"in_flight_upid":upid,
            }),
        )
        .await?;
        deps.proxmox_provision
            .wait_for_upid(&base, &target.node, &upid, Duration::from_secs(120))
            .await?;
    }
    let result = serde_json::json!({"vmid":target.vmid,"node":target.node,"type":target.resource_type,
        "name":target.name,"action":approval.action_name,"expected_state":desired,"external":true});
    record_audit_event(
        &deps.pool,
        NewAuditEvent {
            tenant_id: Some(tenant),
            project_id: None,
            resource_id: None,
            task_id: Some(task_id),
            approval_id: Some(approval.id),
            actor_kind: "system",
            actor_id: "nightly-worker",
            action: &approval.action_name,
            policy_decision: "approved_human_executed",
            correlation_id: &approval.id.to_string(),
            payload: result.clone(),
            outcome: "succeeded",
        },
    )
    .await?;
    mark_task_succeeded(
        &deps.pool,
        task_id,
        tenant,
        &result,
        "Operação externa aprovada concluída pelo Proxmox.",
    )
    .await?;
    guard
        .commit()
        .await
        .map_err(nightly_infrastructure::InfraError::from)?;
    Ok(())
}

async fn poll_and_store_guest_ipv4(
    deps: &WorkerDependencies,
    tenant_id: Uuid,
    spec: &TofuResourceSpec,
) -> Option<String> {
    let overview = deps.proxmox.refresh().await;
    if !matches!(
        overview.status,
        nightly_domain::ClusterConnectionStatus::Connected
    ) {
        return None;
    }
    for attempt in 0..8 {
        if attempt > 0 {
            tokio::time::sleep(Duration::from_millis(1500)).await;
        }
        if let Some(ip) = deps
            .proxmox
            .fetch_guest_ipv4(&spec.node, &spec.resource_type, spec.vmid)
            .await
        {
            let _ = nightly_infrastructure::db::resources::update_resource_ipv4(
                &deps.pool,
                tenant_id,
                spec.resource_id,
                &ip,
            )
            .await;
            return Some(ip);
        }
    }
    None
}

async fn execute_create_with_reconciliation(
    deps: &WorkerDependencies,
    task_id: Uuid,
    tenant_id: Uuid,
    approval: &nightly_domain::ApprovalRecord,
    spec: &TofuResourceSpec,
) -> Result<serde_json::Value, QueueError> {
    let inspection = deps
        .proxmox_provision
        .inspect_guest(spec.resource_id, &spec.node, &spec.resource_type, spec.vmid)
        .await?;

    match inspection {
        GuestInspection::ManagedMatch(remote) => {
            if let Some(lock) = &remote.lock {
                return Err(QueueError::Infra(
                    nightly_infrastructure::InfraError::Config(format!(
                        "guest {} já existe no Proxmox com lock ativo ({lock}); reserva mantida até reconciliação",
                        spec.vmid
                    )),
                ));
            }
            if !create_dimensions_match(&remote, spec) {
                let msg = format!(
                    "guest {} existe no Proxmox com dimensões divergentes (cpu={:?}, mem={:?}, disk={:?}); criação parcial mantida para reconciliação",
                    spec.vmid, remote.cpu_cores, remote.memory_mib, remote.storage_gib
                );
                let _ = mark_resource_state(
                    &deps.pool,
                    tenant_id,
                    spec.resource_id,
                    "failed",
                    "failed",
                    Some(&msg),
                )
                .await;
                return Err(QueueError::Infra(
                    nightly_infrastructure::InfraError::Config(msg),
                ));
            }

            let mut state_opt = deps
                .tofu
                .pull_state(&deps.pool, &deps.proxmox_provision, spec)
                .await
                .unwrap_or(None);
            let has_state = state_opt.as_ref().is_some_and(state_has_managed_resources);
            if !has_state {
                append_task_progress(
                    &deps.pool,
                    task_id,
                    tenant_id,
                    55,
                    "Guest já existe no Proxmox; importando para o estado OpenTofu sem repetir apply...",
                )
                .await?;
                match deps
                    .tofu
                    .import_existing(&deps.pool, &deps.proxmox_provision, spec)
                    .await
                {
                    Ok(imported) => state_opt = imported,
                    Err(err) => {
                        let msg = format!(
                            "guest {} existe no Proxmox, mas a importação OpenTofu falhou ({err}); reserva mantida",
                            spec.vmid
                        );
                        let _ = mark_resource_state(
                            &deps.pool,
                            tenant_id,
                            spec.resource_id,
                            "failed",
                            "failed",
                            Some(&msg),
                        )
                        .await;
                        return Err(QueueError::Infra(
                            nightly_infrastructure::InfraError::Config(msg),
                        ));
                    }
                }
            }

            if let Some(state) = state_opt.filter(state_has_managed_resources) {
                let _ = record_tofu_state_version(
                    &deps.pool,
                    tenant_id,
                    spec.resource_id,
                    &spec.workspace,
                    &approval.action_name,
                    &state,
                )
                .await;
                mark_resource_provisioned_with_state(
                    &deps.pool,
                    tenant_id,
                    spec.resource_id,
                    approval.reservation_id,
                    spec.cpu_cores,
                    spec.memory_mib,
                    spec.storage_gib,
                    remote.power_state.as_deref().or(Some("running")),
                )
                .await?;
                Ok(serde_json::json!({
                    "action": approval.action_name,
                    "resource_id": spec.resource_id,
                    "vmid": spec.vmid,
                    "workspace": spec.workspace,
                    "reconciled": true,
                    "repeated_apply": false,
                    "state_imported": !has_state,
                }))
            } else {
                let msg = format!(
                    "guest {} existe no Proxmox, mas o estado OpenTofu permanece vazio; reserva mantida para reconciliação",
                    spec.vmid
                );
                let _ = mark_resource_state(
                    &deps.pool,
                    tenant_id,
                    spec.resource_id,
                    "failed",
                    "failed",
                    Some(&msg),
                )
                .await;
                Err(QueueError::Infra(
                    nightly_infrastructure::InfraError::Config(msg),
                ))
            }
        }
        GuestInspection::ForeignGuest => {
            let msg = "VMID não corresponde ao recurso aprovado".to_string();
            let pulled = deps
                .tofu
                .pull_state(&deps.pool, &deps.proxmox_provision, spec)
                .await;
            if let Ok(state_opt) = pulled
                && !state_opt.as_ref().is_some_and(state_has_managed_resources)
            {
                let _ = fail_uncreated_resource_and_release(
                    &deps.pool,
                    tenant_id,
                    spec.resource_id,
                    approval.reservation_id,
                    &msg,
                )
                .await;
            } else {
                let _ = mark_resource_state(
                    &deps.pool,
                    tenant_id,
                    spec.resource_id,
                    "failed",
                    "failed",
                    Some(&msg),
                )
                .await;
            }
            Err(QueueError::Unapproved(msg))
        }
        GuestInspection::Absent => {
            if spec.resource_type == "vm"
                && let Some(raw) = spec.template.strip_prefix("vm-template:")
            {
                let template_vmid = raw
                    .parse::<i32>()
                    .map_err(|_| QueueError::Unapproved("VMID do template inválido".into()))?;
                deps.proxmox_provision
                    .verify_vm_template(&spec.node, template_vmid)
                    .await?;
            }
            let pre_state = deps
                .tofu
                .pull_state(&deps.pool, &deps.proxmox_provision, spec)
                .await;
            if let Ok(Some(state)) = &pre_state
                && state_has_managed_resources(state)
            {
                let msg = format!(
                    "drift detectado: guest {} ausente no Proxmox, mas estado OpenTofu contém recursos; reserva mantida para reconciliação",
                    spec.vmid
                );
                let _ = mark_resource_state(
                    &deps.pool,
                    tenant_id,
                    spec.resource_id,
                    "failed",
                    "failed",
                    Some(&msg),
                )
                .await;
                return Err(QueueError::Infra(
                    nightly_infrastructure::InfraError::Config(msg),
                ));
            }
            if let Err(err) = pre_state {
                let msg = format!(
                    "não foi possível confirmar o estado OpenTofu antes de criar guest {} ({err}); reserva mantida",
                    spec.vmid
                );
                let _ = mark_resource_state(
                    &deps.pool,
                    tenant_id,
                    spec.resource_id,
                    "failed",
                    "failed",
                    Some(&msg),
                )
                .await;
                return Err(err.into());
            }

            let plan_task_id = approval.plan_task_id.ok_or_else(|| {
                QueueError::Unapproved("aprovação sem tarefa de plano revisada".to_string())
            })?;
            save_task_checkpoint(
                &deps.pool,
                task_id,
                tenant_id,
                &serde_json::json!({
                    "phase": "apply_started",
                    "action": approval.action_name,
                    "vmid": spec.vmid,
                }),
            )
            .await?;

            match deps
                .tofu
                .apply(&deps.pool, &deps.proxmox_provision, spec, plan_task_id)
                .await
            {
                Ok((_output, state_json)) => {
                    if let Some(state) = state_json {
                        let _ = record_tofu_state_version(
                            &deps.pool,
                            tenant_id,
                            spec.resource_id,
                            &spec.workspace,
                            &approval.action_name,
                            &state,
                        )
                        .await;
                    }
                    mark_resource_provisioned(
                        &deps.pool,
                        tenant_id,
                        spec.resource_id,
                        approval.reservation_id,
                        spec.cpu_cores,
                        spec.memory_mib,
                        spec.storage_gib,
                    )
                    .await?;
                    Ok(serde_json::json!({
                        "action": approval.action_name,
                        "resource_id": spec.resource_id,
                        "vmid": spec.vmid,
                        "workspace": spec.workspace,
                        "reconciled": false,
                        "repeated_apply": false,
                    }))
                }
                Err(apply_err) => {
                    let msg = apply_err.to_string();
                    let post_guest = deps
                        .proxmox_provision
                        .inspect_guest(spec.resource_id, &spec.node, &spec.resource_type, spec.vmid)
                        .await;
                    let post_state = deps
                        .tofu
                        .pull_state(&deps.pool, &deps.proxmox_provision, spec)
                        .await;

                    match (post_guest, post_state) {
                        (Ok(GuestInspection::Absent), Ok(state_opt))
                            if !state_opt.as_ref().is_some_and(state_has_managed_resources) =>
                        {
                            let _ = fail_uncreated_resource_and_release(
                                &deps.pool,
                                tenant_id,
                                spec.resource_id,
                                approval.reservation_id,
                                &msg,
                            )
                            .await;
                        }
                        (Ok(GuestInspection::ManagedMatch(remote)), Ok(Some(state)))
                            if remote.lock.is_none()
                                && create_dimensions_match(&remote, spec)
                                && state_has_managed_resources(&state) =>
                        {
                            let _ = record_tofu_state_version(
                                &deps.pool,
                                tenant_id,
                                spec.resource_id,
                                &spec.workspace,
                                &approval.action_name,
                                &state,
                            )
                            .await;
                            mark_resource_provisioned_with_state(
                                &deps.pool,
                                tenant_id,
                                spec.resource_id,
                                approval.reservation_id,
                                spec.cpu_cores,
                                spec.memory_mib,
                                spec.storage_gib,
                                remote.power_state.as_deref().or(Some("running")),
                            )
                            .await?;
                            return Ok(serde_json::json!({
                                "action": approval.action_name,
                                "resource_id": spec.resource_id,
                                "vmid": spec.vmid,
                                "workspace": spec.workspace,
                                "reconciled": true,
                                "repeated_apply": false,
                            }));
                        }
                        _ => {
                            let held_msg = format!(
                                "{msg} (estado remoto/OpenTofu parcial ou inacessível; reserva mantida para reconciliação)"
                            );
                            let _ = mark_resource_state(
                                &deps.pool,
                                tenant_id,
                                spec.resource_id,
                                "failed",
                                "failed",
                                Some(&held_msg),
                            )
                            .await;
                        }
                    }
                    Err(apply_err.into())
                }
            }
        }
    }
}

async fn execute_resize_with_reconciliation(
    deps: &WorkerDependencies,
    task_id: Uuid,
    tenant_id: Uuid,
    approval: &nightly_domain::ApprovalRecord,
    spec: &TofuResourceSpec,
    was_interrupted: bool,
) -> Result<serde_json::Value, QueueError> {
    let old_alloc = get_resource_allocation(&deps.pool, tenant_id, spec.resource_id).await?;
    let remote = match deps
        .proxmox_provision
        .inspect_guest(spec.resource_id, &spec.node, &spec.resource_type, spec.vmid)
        .await
    {
        Ok(GuestInspection::ManagedMatch(r)) => r,
        Ok(GuestInspection::Absent) => {
            let msg = format!(
                "guest {} ausente no Proxmox durante resize; reserva mantida para reconciliação",
                spec.vmid
            );
            let _ = record_resize_failure(&deps.pool, tenant_id, spec.resource_id, &msg).await;
            return Err(QueueError::Infra(
                nightly_infrastructure::InfraError::Config(msg),
            ));
        }
        Ok(GuestInspection::ForeignGuest) => {
            let msg = "VMID não corresponde ao recurso aprovado".to_string();
            let _ = record_resize_failure(&deps.pool, tenant_id, spec.resource_id, &msg).await;
            return Err(QueueError::Unapproved(msg));
        }
        Err(err) => {
            let msg = format!(
                "falha ao inspecionar guest {} antes do resize ({err}); reserva mantida",
                spec.vmid
            );
            let _ = record_resize_failure(&deps.pool, tenant_id, spec.resource_id, &msg).await;
            return Err(err.into());
        }
    };

    if let Some(lock) = &remote.lock {
        let msg = format!(
            "guest {} possui lock ativo no Proxmox ({lock}); reserva mantida para reconciliação",
            spec.vmid
        );
        let _ = record_resize_failure(&deps.pool, tenant_id, spec.resource_id, &msg).await;
        return Err(QueueError::Infra(
            nightly_infrastructure::InfraError::Config(msg),
        ));
    }

    let target = (spec.cpu_cores, spec.memory_mib, spec.storage_gib);
    if dimensions_match(&remote, target.0, target.1, target.2)
        && (was_interrupted || old_alloc != Some(target))
    {
        append_task_progress(
            &deps.pool,
            task_id,
            tenant_id,
            60,
            "Dimensões alvo já aplicadas no Proxmox; reconciliando estado sem repetir apply...",
        )
        .await?;
        let state_opt = match deps
            .tofu
            .pull_state(&deps.pool, &deps.proxmox_provision, spec)
            .await
        {
            Ok(Some(st)) if state_has_managed_resources(&st) => {
                if deps.tofu.is_bin_available() {
                    deps.tofu
                        .refresh_state(&deps.pool, &deps.proxmox_provision, spec)
                        .await
                        .ok()
                        .flatten()
                        .or(Some(st))
                } else {
                    Some(st)
                }
            }
            _ => None,
        };
        if let Some(state) = state_opt.filter(state_has_managed_resources) {
            let _ = record_tofu_state_version(
                &deps.pool,
                tenant_id,
                spec.resource_id,
                &spec.workspace,
                &approval.action_name,
                &state,
            )
            .await;
        }
        mark_resource_provisioned(
            &deps.pool,
            tenant_id,
            spec.resource_id,
            approval.reservation_id,
            spec.cpu_cores,
            spec.memory_mib,
            spec.storage_gib,
        )
        .await?;
        return Ok(serde_json::json!({
            "action": approval.action_name,
            "resource_id": spec.resource_id,
            "vmid": spec.vmid,
            "workspace": spec.workspace,
            "reconciled": true,
            "repeated_apply": false,
        }));
    }

    if let Some((oc, om, od)) = old_alloc
        && !dimensions_match(&remote, oc, om, od)
    {
        let msg = format!(
            "resize parcial detectado no Proxmox (cpu={:?}, mem={:?}, disk={:?}; esperado anterior=({oc}, {om}, {od}), alvo={target:?}); reserva mantida",
            remote.cpu_cores, remote.memory_mib, remote.storage_gib
        );
        let _ = record_resize_failure(&deps.pool, tenant_id, spec.resource_id, &msg).await;
        return Err(QueueError::Infra(
            nightly_infrastructure::InfraError::Config(msg),
        ));
    }

    let plan_task_id = approval.plan_task_id.ok_or_else(|| {
        QueueError::Unapproved("aprovação sem tarefa de plano revisada".to_string())
    })?;
    save_task_checkpoint(
        &deps.pool,
        task_id,
        tenant_id,
        &serde_json::json!({
            "phase": "apply_started",
            "action": approval.action_name,
            "vmid": spec.vmid,
        }),
    )
    .await?;

    match deps
        .tofu
        .apply(&deps.pool, &deps.proxmox_provision, spec, plan_task_id)
        .await
    {
        Ok((_output, state_json)) => {
            if let Some(state) = state_json {
                let _ = record_tofu_state_version(
                    &deps.pool,
                    tenant_id,
                    spec.resource_id,
                    &spec.workspace,
                    &approval.action_name,
                    &state,
                )
                .await;
            }
            mark_resource_provisioned(
                &deps.pool,
                tenant_id,
                spec.resource_id,
                approval.reservation_id,
                spec.cpu_cores,
                spec.memory_mib,
                spec.storage_gib,
            )
            .await?;
            Ok(serde_json::json!({
                "action": approval.action_name,
                "resource_id": spec.resource_id,
                "vmid": spec.vmid,
                "workspace": spec.workspace,
                "reconciled": false,
                "repeated_apply": false,
            }))
        }
        Err(apply_err) => {
            let msg = apply_err.to_string();
            let post_guest = deps
                .proxmox_provision
                .inspect_guest(spec.resource_id, &spec.node, &spec.resource_type, spec.vmid)
                .await;
            let post_state = deps
                .tofu
                .pull_state(&deps.pool, &deps.proxmox_provision, spec)
                .await;

            match post_guest {
                Ok(GuestInspection::ManagedMatch(after)) if after.lock.is_none() => {
                    if dimensions_match(&after, target.0, target.1, target.2)
                        && let Ok(Some(state)) = post_state
                        && state_has_managed_resources(&state)
                    {
                        let _ = record_tofu_state_version(
                            &deps.pool,
                            tenant_id,
                            spec.resource_id,
                            &spec.workspace,
                            &approval.action_name,
                            &state,
                        )
                        .await;
                        mark_resource_provisioned(
                            &deps.pool,
                            tenant_id,
                            spec.resource_id,
                            approval.reservation_id,
                            spec.cpu_cores,
                            spec.memory_mib,
                            spec.storage_gib,
                        )
                        .await?;
                        return Ok(serde_json::json!({
                            "action": approval.action_name,
                            "resource_id": spec.resource_id,
                            "vmid": spec.vmid,
                            "workspace": spec.workspace,
                            "reconciled": true,
                            "repeated_apply": false,
                        }));
                    }
                    if let Some((oc, om, od)) = old_alloc
                        && dimensions_match(&after, oc, om, od)
                    {
                        if let Some(rid) = approval.reservation_id {
                            let _ = release_reservation(&deps.pool, tenant_id, rid).await;
                        }
                        let _ =
                            record_resize_failure(&deps.pool, tenant_id, spec.resource_id, &msg)
                                .await;
                    } else {
                        let held_msg = format!(
                            "{msg} (alteração parcial no Proxmox; reserva mantida para reconciliação)"
                        );
                        let _ = record_resize_failure(
                            &deps.pool,
                            tenant_id,
                            spec.resource_id,
                            &held_msg,
                        )
                        .await;
                    }
                }
                _ => {
                    let held_msg = format!(
                        "{msg} (estado remoto inacessível ou com lock; reserva mantida para reconciliação)"
                    );
                    let _ =
                        record_resize_failure(&deps.pool, tenant_id, spec.resource_id, &held_msg)
                            .await;
                }
            }
            Err(apply_err.into())
        }
    }
}

async fn execute_power_with_reconciliation(
    deps: &WorkerDependencies,
    task_id: Uuid,
    tenant_id: Uuid,
    approval: &nightly_domain::ApprovalRecord,
    spec: &TofuResourceSpec,
    task_prior: &nightly_domain::TaskRecord,
) -> Result<serde_json::Value, QueueError> {
    let remote = match deps
        .proxmox_provision
        .inspect_guest(spec.resource_id, &spec.node, &spec.resource_type, spec.vmid)
        .await?
    {
        GuestInspection::ManagedMatch(r) => r,
        GuestInspection::Absent => {
            return Err(QueueError::Infra(
                nightly_infrastructure::InfraError::Config(format!(
                    "guest {} não encontrado no Proxmox",
                    spec.vmid
                )),
            ));
        }
        GuestInspection::ForeignGuest => {
            return Err(QueueError::Unapproved(
                "VMID não corresponde ao recurso aprovado".into(),
            ));
        }
    };

    let new_state = match approval.action_name.as_str() {
        "shutdown_resource" => "stopped",
        _ => "running",
    };

    if let Some(prev) = &task_prior.result
        && let (Some(upid), Some(endpoint)) =
            (prev["in_flight_upid"].as_str(), prev["endpoint"].as_str())
    {
        append_task_progress(
            &deps.pool,
            task_id,
            tenant_id,
            70,
            &format!("Aguardando conclusão da tarefa Proxmox já iniciada ({upid})..."),
        )
        .await?;
        deps.proxmox_provision
            .wait_for_upid_at(endpoint, &spec.node, upid, Duration::from_secs(120))
            .await?;
        mark_resource_state(
            &deps.pool,
            tenant_id,
            spec.resource_id,
            new_state,
            new_state,
            None,
        )
        .await?;
        return Ok(serde_json::json!({
            "action": approval.action_name,
            "resource_id": spec.resource_id,
            "vmid": spec.vmid,
            "upid": upid,
            "state": new_state,
            "reconciled": true,
        }));
    }

    if (approval.action_name == "start_resource"
        && remote.power_state.as_deref() == Some("running"))
        || (approval.action_name == "shutdown_resource"
            && remote.power_state.as_deref() == Some("stopped"))
    {
        mark_resource_state(
            &deps.pool,
            tenant_id,
            spec.resource_id,
            new_state,
            new_state,
            None,
        )
        .await?;
        return Ok(serde_json::json!({
            "action": approval.action_name,
            "resource_id": spec.resource_id,
            "vmid": spec.vmid,
            "state": new_state,
            "reconciled": true,
        }));
    }

    let (base, upid) = deps
        .proxmox_provision
        .guest_power_action(
            &spec.node,
            &spec.resource_type,
            spec.vmid,
            &approval.action_name,
        )
        .await?;
    save_task_checkpoint(
        &deps.pool,
        task_id,
        tenant_id,
        &serde_json::json!({
            "in_flight_upid": upid,
            "endpoint": base.as_str(),
            "action": approval.action_name,
        }),
    )
    .await?;
    append_task_progress(
        &deps.pool,
        task_id,
        tenant_id,
        70,
        &format!("Aguardando conclusão da tarefa Proxmox {upid}..."),
    )
    .await?;
    deps.proxmox_provision
        .wait_for_upid(&base, &spec.node, &upid, Duration::from_secs(120))
        .await?;
    mark_resource_state(
        &deps.pool,
        tenant_id,
        spec.resource_id,
        new_state,
        new_state,
        None,
    )
    .await?;
    Ok(serde_json::json!({
        "action": approval.action_name,
        "resource_id": spec.resource_id,
        "vmid": spec.vmid,
        "upid": upid,
        "state": new_state,
        "reconciled": false,
    }))
}

async fn execute_delete_with_reconciliation(
    deps: &WorkerDependencies,
    task_id: Uuid,
    tenant_id: Uuid,
    approval: &nightly_domain::ApprovalRecord,
    spec: &TofuResourceSpec,
) -> Result<serde_json::Value, QueueError> {
    let inspection = deps
        .proxmox_provision
        .inspect_guest(spec.resource_id, &spec.node, &spec.resource_type, spec.vmid)
        .await?;

    match inspection {
        GuestInspection::Absent => {
            mark_resource_deleted(&deps.pool, tenant_id, spec.resource_id).await?;
            Ok(serde_json::json!({
                "action": "delete_resource",
                "resource_id": spec.resource_id,
                "vmid": spec.vmid,
                "deleted": true,
                "reconciled": true,
                "repeated_destroy": false,
            }))
        }
        GuestInspection::ForeignGuest => Err(QueueError::Unapproved(
            "VMID não corresponde ao recurso aprovado".into(),
        )),
        GuestInspection::ManagedMatch(remote) => {
            if let Some(lock) = &remote.lock {
                return Err(QueueError::Infra(
                    nightly_infrastructure::InfraError::Config(format!(
                        "guest {} possui lock ativo no Proxmox ({lock}) durante exclusão",
                        spec.vmid
                    )),
                ));
            }
            let plan_task_id = approval.plan_task_id.ok_or_else(|| {
                QueueError::Unapproved("aprovação sem tarefa de plano revisada".to_string())
            })?;
            save_task_checkpoint(
                &deps.pool,
                task_id,
                tenant_id,
                &serde_json::json!({
                    "phase": "destroy_started",
                    "action": approval.action_name,
                    "vmid": spec.vmid,
                }),
            )
            .await?;

            match deps
                .tofu
                .destroy(&deps.pool, &deps.proxmox_provision, spec, plan_task_id)
                .await
            {
                Ok((output, state_json)) => {
                    if let Some(state) = state_json {
                        let _ = record_tofu_state_version(
                            &deps.pool,
                            tenant_id,
                            spec.resource_id,
                            &spec.workspace,
                            &approval.action_name,
                            &state,
                        )
                        .await;
                    }
                    mark_resource_deleted(&deps.pool, tenant_id, spec.resource_id).await?;
                    Ok(serde_json::json!({
                        "action": "delete_resource",
                        "resource_id": spec.resource_id,
                        "vmid": spec.vmid,
                        "deleted": true,
                        "reconciled": false,
                        "tofu_output_bytes": output.len(),
                    }))
                }
                Err(destroy_err) => {
                    if matches!(
                        deps.proxmox_provision
                            .inspect_guest(
                                spec.resource_id,
                                &spec.node,
                                &spec.resource_type,
                                spec.vmid
                            )
                            .await,
                        Ok(GuestInspection::Absent)
                    ) {
                        mark_resource_deleted(&deps.pool, tenant_id, spec.resource_id).await?;
                        return Ok(serde_json::json!({
                            "action": "delete_resource",
                            "resource_id": spec.resource_id,
                            "vmid": spec.vmid,
                            "deleted": true,
                            "reconciled": true,
                            "repeated_destroy": false,
                        }));
                    }
                    Err(destroy_err.into())
                }
            }
        }
    }
}

/// Reconciles `execute_approved_action` tasks orphaned in `running` state after a worker crash
/// when no live Apalis worker holds the job lock.
pub async fn reconcile_interrupted_executions(
    deps: &WorkerDependencies,
    stale_after: Duration,
) -> Result<u64, QueueError> {
    let stale_secs = stale_after.as_secs().max(1) as i64;
    let rows: Vec<(Uuid, Uuid, Uuid)> = sqlx::query_as(
        "SELECT t.id, t.tenant_id, a.id
         FROM tasks t
         JOIN approvals a ON a.tenant_id = t.tenant_id AND a.id::text = t.payload->>'approval_id'
         WHERE t.task_type = 'execute_approved_action'
           AND t.status = 'running'
           AND a.status = 'approved'
           AND a.decided_by IS NOT NULL
           AND COALESCE(t.heartbeat_at, t.started_at, t.created_at) < NOW() - ($1::bigint * INTERVAL '1 second')
           AND NOT EXISTS (
               SELECT 1
               FROM apalis.jobs j
               JOIN apalis.workers w ON w.id = j.lock_by
               WHERE j.job_type = $2
                 AND j.idempotency_key = t.idempotency_key
                 AND j.status IN ('Queued', 'Running')
                 AND w.last_seen > NOW() - INTERVAL '35 seconds'
           )
         ORDER BY t.created_at
         LIMIT 50",
    )
    .bind(stale_secs)
    .bind(DEFAULT_QUEUE_NAME)
    .fetch_all(&deps.pool)
    .await
    .map_err(nightly_infrastructure::InfraError::from)?;

    let mut processed = 0u64;
    for (task_id, tenant_id, approval_id) in rows {
        let job = PlatformJob::ExecuteApprovedAction {
            task_id,
            tenant_id,
            approval_id,
        };
        if let Err(err) = execute_job(&job, deps).await {
            tracing::warn!(%err, %task_id, "Interrupted execution could not be reconciled yet");
            let external = get_approval(&deps.pool, tenant_id, approval_id)
                .await?
                .is_some_and(|a| {
                    nightly_infrastructure::db::external_guests::is_external_action(&a.action_name)
                });
            if external {
                let _ = mark_task_failed(&deps.pool,task_id,tenant_id,
                    &format!("{err}. Confira o estado no Proxmox antes de criar outra proposta externa; nenhuma repetição automática.")).await;
            } else if execution_failure_is_confirmed_absent(&deps.pool, task_id, tenant_id).await? {
                let _ = mark_task_failed(&deps.pool, task_id, tenant_id, &err.to_string()).await;
            } else {
                let _ = mark_task_reconciliation_pending(
                    &deps.pool,
                    task_id,
                    tenant_id,
                    &err.to_string(),
                )
                .await;
            }
            let _ = record_audit_event(
                &deps.pool,
                NewAuditEvent {
                    tenant_id: Some(tenant_id),
                    project_id: None,
                    resource_id: None,
                    task_id: Some(task_id),
                    approval_id: Some(approval_id),
                    actor_kind: "system",
                    actor_id: "nightly-worker-reconciler",
                    action: "reconcile_interrupted_execution",
                    policy_decision: "error",
                    correlation_id: &task_id.to_string(),
                    payload: serde_json::json!({ "error": err.to_string() }),
                    outcome: "failed",
                },
            )
            .await;
        }
        processed += 1;
    }
    Ok(processed)
}

/// The committed control-plane task is the durable dispatch intent. Apalis enforces
/// uniqueness on (job_type, idempotency_key) if two dispatchers race.
pub async fn recover_approved_dispatches(
    pool: &PgPool,
    queue: &impl TaskQueue,
) -> Result<(), QueueError> {
    let rows: Vec<(Uuid,Uuid,Uuid,String)> = sqlx::query_as(
        "SELECT t.id,t.tenant_id,a.id,t.idempotency_key FROM tasks t
         JOIN approvals a ON a.tenant_id=t.tenant_id AND a.id::text=t.payload->>'approval_id'
         WHERE t.status='queued' AND t.task_type='execute_approved_action'
           AND a.status='approved' AND a.decided_by IS NOT NULL
           AND NOT EXISTS (SELECT 1 FROM apalis.jobs j WHERE j.job_type=$1 AND j.idempotency_key=t.idempotency_key)
         ORDER BY t.created_at LIMIT 100"
    ).bind(DEFAULT_QUEUE_NAME).fetch_all(pool).await.map_err(nightly_infrastructure::InfraError::from)?;
    for (task_id, tenant_id, approval_id, key) in rows {
        if let Err(err) = queue
            .enqueue(
                PlatformJob::ExecuteApprovedAction {
                    task_id,
                    tenant_id,
                    approval_id,
                },
                &key,
            )
            .await
        {
            tracing::warn!(%err,%task_id,"Approved dispatch will be retried");
        }
    }
    Ok(())
}

pub async fn run_worker(
    pool: PgPool,
    proxmox: ProxmoxReadOnlyClient,
    proxmox_provision: ProxmoxProvisionClient,
    tofu: OpenTofuRunner,
) -> Result<(), QueueError> {
    ApalisPostgresQueue::setup(&pool).await?;

    let recovered = recover_stale_tasks(&pool, 15).await?;
    if recovered > 0 {
        tracing::warn!(recovered, "Recovered stale running tasks on worker startup");
    }

    let queue = ApalisPostgresQueue::new(&pool);
    let deps = WorkerDependencies {
        pool: pool.clone(),
        proxmox,
        proxmox_provision,
        tofu,
    };
    let recovery_deps = deps.clone();
    let recovery_pool = pool.clone();
    let recovery_queue = queue.clone();
    let recovery = async {
        loop {
            if let Err(err) = recover_approved_dispatches(&recovery_pool, &recovery_queue).await {
                tracing::warn!(%err,"Could not recover approved dispatches");
            }
            if let Err(err) =
                reconcile_interrupted_executions(&recovery_deps, Duration::from_secs(40)).await
            {
                tracing::warn!(%err, "Could not reconcile interrupted executions");
            }
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
    };

    let worker_id = format!("nightly-worker-{}", Uuid::new_v4().simple());
    tracing::info!(queue = DEFAULT_QUEUE_NAME, %worker_id, "Nightly Apalis worker started");

    let worker = WorkerBuilder::new(worker_id.as_str())
        .backend(queue.storage())
        .data(deps)
        .build(process_job)
        .run();
    tokio::select! { result = worker => result.map_err(|err| QueueError::Apalis(err.to_string())), _ = recovery => Ok(()) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nightly_infrastructure::db::{self, approvals::approve_approval_and_create_task};

    #[tokio::test]
    async fn approved_task_missing_from_apalis_is_recovered_once() {
        let url = std::env::var("TEST_DATABASE_URL")
            .unwrap_or_else(|_| "postgres://nightly@127.0.0.1:5433/nightly_test".into());
        let pool = db::connect_pool(&url, 5).await.unwrap();
        db::run_migrations(&pool).await.unwrap();
        ApalisPostgresQueue::setup(&pool).await.unwrap();
        let tenant = db::ensure_bootstrap_state(&pool).await.unwrap();
        let subject = Uuid::new_v4().to_string();
        let user:Uuid=sqlx::query_scalar("INSERT INTO users (issuer,subject,email,display_name) VALUES ('test',$1,$1,'Test') RETURNING id")
            .bind(&subject).fetch_one(&pool).await.unwrap();
        let approval:Uuid=sqlx::query_scalar("INSERT INTO approvals (tenant_id,requested_by_actor,action_name,summary,normalized_params,status,expires_at) VALUES ($1,'test','start_resource','test','{}','pending',NOW()+INTERVAL '1 hour') RETURNING id")
            .bind(tenant).fetch_one(&pool).await.unwrap();
        let (_, task) = approve_approval_and_create_task(&pool, tenant, approval, user, None, None)
            .await
            .unwrap();
        let project = db::projects::create_project(&pool, tenant, &subject, "test", "", Some(user))
            .await
            .unwrap();
        let resource_id = Uuid::new_v4();
        let vmid: i32 = sqlx::query_scalar(
            "SELECT GREATEST(COALESCE(MAX(vmid), 500), 500) + 1 FROM vmid_allocations",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO resources(id,tenant_id,project_id,name,resource_type,vmid,node,template,desired_state,observed_state,tofu_state_key)
            VALUES ($1,$2,$3,'test','lxc',$4,'local','test','running','running','ws_test')")
            .bind(resource_id).bind(tenant).bind(project.id).bind(vmid).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO vmid_allocations(vmid,resource_type,tenant_id,resource_id,status) VALUES ($1,'lxc',$2,$3,'allocated')")
            .bind(vmid).bind(tenant).bind(resource_id).execute(&pool).await.unwrap();
        sqlx::query("UPDATE tasks SET project_id=$2 WHERE id=$1")
            .bind(task.id)
            .bind(project.id)
            .execute(&pool)
            .await
            .unwrap();
        let spec = TofuResourceSpec {
            resource_id,
            tenant_id: tenant,
            project_id: project.id,
            resource_type: "lxc".into(),
            workspace: "ws_test".into(),
            vmid,
            hostname: "test".into(),
            node: "local".into(),
            template: "test".into(),
            os_type: "alpine".into(),
            storage_pool: "local".into(),
            bridge: "vmbr0".into(),
            ipv4_cidr: "dhcp".into(),
            ssh_public_key: None,
            ssh_username: None,
            cpu_cores: 1,
            memory_mib: 512,
            storage_gib: 8,
        };
        match lock_execution_target(&pool, &spec, task.id, approval, "start_resource")
            .await
            .unwrap()
        {
            TargetLock::Acquired { _guard, .. } => _guard.rollback().await.unwrap(),
            TargetLock::AlreadySucceeded => panic!("expected acquired lock"),
        }
        sqlx::query("UPDATE vmid_allocations SET status='released',resource_id=NULL WHERE vmid=$1")
            .bind(vmid)
            .execute(&pool)
            .await
            .unwrap();
        assert!(matches!(
            lock_execution_target(&pool, &spec, task.id, approval, "start_resource").await,
            Err(QueueError::Unapproved(_))
        ));
        // Simulate a crash after committing the human decision and before dispatch.
        let queue = ApalisPostgresQueue::new(&pool);
        let (a, b) = tokio::join!(
            recover_approved_dispatches(&pool, &queue),
            recover_approved_dispatches(&pool, &queue)
        );
        a.unwrap();
        b.unwrap();
        recover_approved_dispatches(&pool, &queue).await.unwrap();
        let jobs: Vec<Vec<u8>> = sqlx::query_scalar(
            "SELECT job FROM apalis.jobs WHERE job_type=$1 AND idempotency_key=$2",
        )
        .bind(DEFAULT_QUEUE_NAME)
        .bind(task.idempotency_key)
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(jobs.len(), 1);
        assert!(
            matches!(serde_json::from_slice::<PlatformJob>(&jobs[0]).unwrap(), PlatformJob::ExecuteApprovedAction{task_id,tenant_id,approval_id} if task_id==task.id && tenant_id==tenant && approval_id==approval)
        );
        sqlx::query(
            "UPDATE resources SET observed_state='deleted', desired_state='deleted' WHERE id=$1",
        )
        .bind(resource_id)
        .execute(&pool)
        .await
        .unwrap();
    }

    struct FakeTofuEnv {
        root: std::path::PathBuf,
        bin: std::path::PathBuf,
        work_dir: std::path::PathBuf,
        log_file: std::path::PathBuf,
        state_file: std::path::PathBuf,
        apply_exit_file: std::path::PathBuf,
        runner: OpenTofuRunner,
    }

    impl FakeTofuEnv {
        fn new(state_json: &str, apply_exit: i32) -> Self {
            let root = std::env::temp_dir().join(format!("nightly-rec-test-{}", Uuid::new_v4()));
            let work_dir = root.join("work");
            let modules_dir = root.join("modules");
            std::fs::create_dir_all(modules_dir.join("lxc")).unwrap();
            std::fs::create_dir_all(modules_dir.join("vm")).unwrap();
            std::fs::create_dir_all(&work_dir).unwrap();
            let log_file = root.join("invocations.log");
            let state_file = root.join("state.json");
            let apply_exit_file = root.join("apply_exit.txt");
            std::fs::write(&state_file, state_json).unwrap();
            std::fs::write(&apply_exit_file, apply_exit.to_string()).unwrap();

            #[cfg(windows)]
            let bin = {
                let p = root.join("tofu.cmd");
                let script = format!(
                    "@echo off\r\n\
                     echo %*>> \"{}\"\r\n\
                     if \"%~1\"==\"version\" goto :do_version\r\n\
                     if \"%~1\"==\"state\" goto :do_state\r\n\
                     if \"%~1\"==\"apply\" goto :do_apply\r\n\
                     exit /b 0\r\n\
                     :do_version\r\n\
                     echo OpenTofu v1.9.0-fake\r\n\
                     exit /b 0\r\n\
                     :do_state\r\n\
                     if \"%~2\"==\"pull\" type \"{}\"\r\n\
                     exit /b 0\r\n\
                     :do_apply\r\n\
                     set /p EXITCODE=<\"{}\"\r\n\
                     exit /b %EXITCODE%\r\n",
                    log_file.display(),
                    state_file.display(),
                    apply_exit_file.display()
                );
                std::fs::write(&p, script).unwrap();
                p
            };
            #[cfg(not(windows))]
            let bin = {
                use std::os::unix::fs::PermissionsExt;
                let p = root.join("tofu");
                let script = format!(
                    "#!/bin/sh\n\
                     echo \"$*\" >> \"{}\"\n\
                     if [ \"$1\" = \"version\" ]; then echo \"OpenTofu v1.9.0-fake\"; exit 0; fi\n\
                     if [ \"$1\" = \"init\" ] || [ \"$1\" = \"workspace\" ] || [ \"$1\" = \"import\" ]; then exit 0; fi\n\
                     if [ \"$1\" = \"state\" ] && [ \"$2\" = \"pull\" ]; then cat \"{}\"; exit 0; fi\n\
                     if [ \"$1\" = \"apply\" ]; then exit $(cat \"{}\"); fi\n\
                     exit 0\n",
                    log_file.display(),
                    state_file.display(),
                    apply_exit_file.display()
                );
                std::fs::write(&p, script).unwrap();
                let mut perms = std::fs::metadata(&p).unwrap().permissions();
                perms.set_mode(0o755);
                std::fs::set_permissions(&p, perms).unwrap();
                p
            };

            let runner = OpenTofuRunner::new(nightly_infrastructure::OpenTofuConfig {
                tofu_bin: bin.clone(),
                work_dir: work_dir.clone(),
                modules_dir,
                state_backend: "pg".to_string(),
                pg_conn_str: String::new(),
                pg_schema_name: "nightly_tofu_state".to_string(),
                s3_endpoint: None,
                s3_bucket: None,
                s3_region: "us-east-1".to_string(),
                s3_access_key: None,
                s3_secret_key: None,
            });
            Self {
                root,
                bin,
                work_dir,
                log_file,
                state_file,
                apply_exit_file,
                runner,
            }
        }

        fn create_saved_plan(&self, resource_id: Uuid, plan_task_id: Uuid) {
            let dir = self.work_dir.join(resource_id.to_string());
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(format!("plan-{plan_task_id}.tfplan")), "fake-plan").unwrap();
        }

        fn count_invocations(&self, prefix: &str) -> usize {
            let content = std::fs::read_to_string(&self.log_file).unwrap_or_default();
            content
                .lines()
                .filter(|line| line.trim().starts_with(prefix))
                .count()
        }

        fn set_state(&self, state_json: &str) {
            std::fs::write(&self.state_file, state_json).unwrap();
        }

        fn set_apply_exit(&self, code: i32) {
            std::fs::write(&self.apply_exit_file, code.to_string()).unwrap();
        }
    }

    impl Drop for FakeTofuEnv {
        fn drop(&mut self) {
            let _ = &self.bin;
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    fn non_empty_state_json() -> &'static str {
        r#"{"version":4,"resources":[{"mode":"managed","type":"proxmox_virtual_environment_container","name":"this","instances":[{"attributes":{"vm_id":205}}]}]}"#
    }

    fn empty_state_json() -> &'static str {
        r#"{"version":4,"resources":[]}"#
    }

    static RECONCILE_TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    async fn setup_reconcile_pool() -> PgPool {
        let url = std::env::var("TEST_DATABASE_URL")
            .unwrap_or_else(|_| "postgres://nightly@127.0.0.1:5433/nightly_test".into());
        let pool = db::connect_pool(&url, 10).await.unwrap();
        db::run_migrations(&pool).await.unwrap();
        ApalisPostgresQueue::setup(&pool).await.unwrap();
        pool
    }

    async fn create_tenant_with_quota(pool: &PgPool, cpu: i32) -> (Uuid, Uuid, Uuid) {
        let slug = format!("rec-{}", Uuid::new_v4().simple());
        let tenant: Uuid = sqlx::query_scalar(
            "INSERT INTO tenants (slug, name, status) VALUES ($1, $1, 'active') RETURNING id",
        )
        .bind(&slug)
        .fetch_one(pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO quota_policies (scope_type, scope_id, tenant_id, max_cpu_cores, max_memory_mib, max_storage_gib, max_vms, max_lxcs)
             VALUES ('tenant', $1, $1, $2, 8192, 100, 10, 10)",
        )
        .bind(tenant)
        .bind(cpu)
        .execute(pool)
        .await
        .unwrap();
        let sub = Uuid::new_v4().to_string();
        let user: Uuid = sqlx::query_scalar(
            "INSERT INTO users (issuer, subject, email, display_name) VALUES ('test', $1, $1, 'Tester') RETURNING id",
        )
        .bind(&sub)
        .fetch_one(pool)
        .await
        .unwrap();
        let project = db::projects::create_project(pool, tenant, &slug, "Rec", "", Some(user))
            .await
            .unwrap();
        (tenant, user, project.id)
    }

    fn build_mock_clients(url: &str) -> (ProxmoxReadOnlyClient, ProxmoxProvisionClient) {
        let ro = ProxmoxReadOnlyClient::new(
            nightly_infrastructure::ProxmoxConfig::unconfigured_for_endpoint(
                url,
                Duration::from_secs(3),
            )
            .unwrap(),
        )
        .unwrap();
        let prov = ProxmoxProvisionClient::new(
            nightly_infrastructure::ProxmoxProvisionConfig::with_token_for_endpoint(
                url,
                "nightly-prov@pve!test",
                "fake-secret",
                Duration::from_secs(3),
            )
            .unwrap(),
        )
        .unwrap();
        (ro, prov)
    }

    async fn spawn_pve_mock(
        mode: std::sync::Arc<tokio::sync::RwLock<serde_json::Value>>,
        resource_id: Uuid,
        vmid: i32,
    ) -> (String, tokio::task::JoinHandle<()>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let mode = mode.clone();
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let n = match stream.read(&mut buf).await {
                        Ok(n) if n > 0 => n,
                        _ => return,
                    };
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let first_line = req.lines().next().unwrap_or_default();
                    let raw_path = first_line.split_whitespace().nth(1).unwrap_or("/");
                    let path = raw_path.split('?').next().unwrap_or("/");
                    let m = mode.read().await.clone();
                    let kind = m["kind"].as_str().unwrap_or("absent");

                    let (status, body) = if path == "/api2/json/version" {
                        ("200 OK", serde_json::json!({"data": {"version": "9.2.3"}}))
                    } else if path == format!("/api2/json/nodes/datacenter01/lxc/{vmid}/config") {
                        match kind {
                            "present" => (
                                "200 OK",
                                serde_json::json!({
                                    "data": {
                                        "description": format!("Nightly managed (resource_id={resource_id})"),
                                        "cores": m["cores"].as_i64().unwrap_or(2),
                                        "memory": m["memory"].as_i64().unwrap_or(1024),
                                        "rootfs": format!("local-zfs:subvol-{vmid}-disk-0,size={}G", m["disk"].as_i64().unwrap_or(8)),
                                        "lock": m["lock"],
                                    }
                                }),
                            ),
                            "error" => {
                                ("503 Service Unavailable", serde_json::json!({"data": null}))
                            }
                            _ => (
                                "500 Internal Server Error",
                                serde_json::json!({"errors": format!("Configuration file 'nodes/datacenter01/lxc/{vmid}.conf' does not exist")}),
                            ),
                        }
                    } else if path
                        == format!("/api2/json/nodes/datacenter01/lxc/{vmid}/status/current")
                    {
                        if kind == "present" {
                            (
                                "200 OK",
                                serde_json::json!({
                                    "data": {"status": m["power"].as_str().unwrap_or("running")}
                                }),
                            )
                        } else {
                            ("404 Not Found", serde_json::json!({"data": null}))
                        }
                    } else if path == "/api2/json/cluster/nextid" {
                        if kind == "present" {
                            (
                                "400 Bad Request",
                                serde_json::json!({"errors": "already exists"}),
                            )
                        } else if kind == "error" {
                            ("503 Service Unavailable", serde_json::json!({"data": null}))
                        } else {
                            ("200 OK", serde_json::json!({"data": vmid.to_string()}))
                        }
                    } else {
                        ("404 Not Found", serde_json::json!({"data": null}))
                    };

                    let payload = body.to_string();
                    let resp = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
                        payload.len()
                    );
                    let _ = stream.write_all(resp.as_bytes()).await;
                    let _ = stream.flush().await;
                });
            }
        });
        (format!("http://{addr}"), handle)
    }

    async fn propose_plan_and_approve_lxc(
        pool: &PgPool,
        tenant: Uuid,
        project_id: Uuid,
        user: Uuid,
        cpu: i32,
        existing_vmids: Vec<i64>,
    ) -> (
        nightly_domain::ManagedResource,
        nightly_domain::ApprovalRecord,
        nightly_domain::TaskRecord,
        Uuid,
    ) {
        let out = db::resources::propose_create_resource(
            pool,
            db::resources::ProposeCreateResourceParams {
                tenant_id: tenant,
                project_id,
                requested_by_user_id: Some(user),
                requested_by_actor: "user:test".into(),
                app_env: "development".into(),
                resource_type: nightly_domain::ResourceType::Lxc,
                hostname: format!("rec-{}", Uuid::new_v4().simple()),
                node: "datacenter01".into(),
                template: "local:vztmpl/alpine.tar.xz".into(),
                os_type: "alpine".into(),
                storage_pool: "local-zfs".into(),
                bridge: "vmbr0".into(),
                ipv4_cidr: Some("dhcp".into()),
                ssh_public_key: Some("ssh-ed25519 test-key".into()),
                ssh_username: None,
                cpu_cores: cpu,
                memory_mib: 1024,
                storage_gib: 8,
                existing_cluster_vmids: existing_vmids,
            },
        )
        .await
        .unwrap();
        let plan_task = db::approvals::create_plan_task(pool, tenant, out.approval.id, user)
            .await
            .unwrap();
        db::approvals::save_approval_plan_output(
            pool,
            tenant,
            out.approval.id,
            plan_task.id,
            "fake plan output",
        )
        .await
        .unwrap();
        let (approval, exec_task) = approve_approval_and_create_task(
            pool,
            tenant,
            out.approval.id,
            user,
            Some("ok"),
            Some(plan_task.id),
        )
        .await
        .unwrap();
        (out.resource, approval, exec_task, plan_task.id)
    }

    async fn cleanup_stale_test_task(pool: &PgPool, task_id: Uuid) {
        let _ = sqlx::query("DELETE FROM tasks WHERE id=$1")
            .bind(task_id)
            .execute(pool)
            .await;
    }

    #[tokio::test]
    async fn uncertain_remote_state_remains_eligible_for_reconciliation() {
        let _guard = RECONCILE_TEST_LOCK.lock().await;
        let pool = setup_reconcile_pool().await;
        let (tenant, user, project_id) = create_tenant_with_quota(&pool, 2).await;
        let (resource, approval, task, plan_task_id) =
            propose_plan_and_approve_lxc(&pool, tenant, project_id, user, 2, (200..450).collect())
                .await;
        let vmid = resource.vmid.unwrap();
        sqlx::query("UPDATE tasks SET status='running', attempts=1, started_at=NOW()-INTERVAL '120 seconds', heartbeat_at=NOW()-INTERVAL '120 seconds' WHERE id=$1")
            .bind(task.id).execute(&pool).await.unwrap();

        let fake_tofu = FakeTofuEnv::new(non_empty_state_json(), 0);
        fake_tofu.create_saved_plan(resource.id, plan_task_id);
        let mode = std::sync::Arc::new(tokio::sync::RwLock::new(serde_json::json!({
            "kind": "error",
        })));
        let (url, server) = spawn_pve_mock(mode.clone(), resource.id, vmid).await;
        let (ro, provision) = build_mock_clients(&url);
        let deps = WorkerDependencies {
            pool: pool.clone(),
            proxmox: ro,
            proxmox_provision: provision,
            tofu: fake_tofu.runner.clone(),
        };

        reconcile_interrupted_executions(&deps, Duration::from_secs(40))
            .await
            .unwrap();
        let status: String = sqlx::query_scalar("SELECT status FROM tasks WHERE id=$1")
            .bind(task.id)
            .fetch_one(&pool)
            .await
            .unwrap();
        let reservation: String =
            sqlx::query_scalar("SELECT status FROM quota_reservations WHERE id=$1")
                .bind(approval.reservation_id.unwrap())
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(status, "running");
        assert_eq!(reservation, "active");
        assert_eq!(fake_tofu.count_invocations("apply"), 0);

        *mode.write().await = serde_json::json!({
            "kind": "present", "cores": 2, "memory": 1024, "disk": 8, "power": "running"
        });
        sqlx::query("UPDATE tasks SET heartbeat_at=NOW()-INTERVAL '120 seconds' WHERE id=$1")
            .bind(task.id)
            .execute(&pool)
            .await
            .unwrap();
        reconcile_interrupted_executions(&deps, Duration::from_secs(40))
            .await
            .unwrap();
        let status: String = sqlx::query_scalar("SELECT status FROM tasks WHERE id=$1")
            .bind(task.id)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(status, "succeeded");
        assert_eq!(fake_tofu.count_invocations("apply"), 0);
        cleanup_stale_test_task(&pool, task.id).await;
        server.abort();
    }

    #[tokio::test]
    async fn worker_crash_after_remote_create_reconciles_without_repeating_apply_or_releasing_quota()
     {
        let _guard = RECONCILE_TEST_LOCK.lock().await;
        let pool = setup_reconcile_pool().await;
        let (tenant, user, project_id) = create_tenant_with_quota(&pool, 2).await;
        let (resource, approval, exec_task, plan_task_id) =
            propose_plan_and_approve_lxc(&pool, tenant, project_id, user, 2, (200..450).collect())
                .await;
        let vmid = resource.vmid.unwrap();

        // Simulate a worker that crashed after remote creation finished but before DB commit.
        sqlx::query(
            "UPDATE tasks SET status='running', attempts=1, started_at=NOW()-INTERVAL '120 seconds', heartbeat_at=NOW()-INTERVAL '120 seconds' WHERE id=$1",
        )
        .bind(exec_task.id)
        .execute(&pool)
        .await
        .unwrap();

        // recover_stale_tasks must leave execute_approved_action untouched for reconciliation.
        let _ = recover_stale_tasks(&pool, 1).await.unwrap();
        let still_running: String = sqlx::query_scalar("SELECT status FROM tasks WHERE id=$1")
            .bind(exec_task.id)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(still_running, "running");

        let fake_tofu = FakeTofuEnv::new(non_empty_state_json(), 0);
        fake_tofu.create_saved_plan(resource.id, plan_task_id);
        let mode = std::sync::Arc::new(tokio::sync::RwLock::new(serde_json::json!({
            "kind": "present",
            "cores": 2,
            "memory": 1024,
            "disk": 8,
            "power": "running",
        })));
        let (url, srv) = spawn_pve_mock(mode, resource.id, vmid).await;
        let (ro, prov) = build_mock_clients(&url);
        let deps = WorkerDependencies {
            pool: pool.clone(),
            proxmox: ro,
            proxmox_provision: prov,
            tofu: fake_tofu.runner.clone(),
        };

        let count = reconcile_interrupted_executions(&deps, Duration::from_secs(40))
            .await
            .unwrap();
        assert!(count >= 1);
        assert_eq!(fake_tofu.count_invocations("apply"), 0);

        let q_status: String =
            sqlx::query_scalar("SELECT status FROM quota_reservations WHERE id=$1")
                .bind(approval.reservation_id.unwrap())
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(q_status, "committed");

        let alloc: (i32, i64, i64) = sqlx::query_as(
            "SELECT cpu_cores, memory_mib, storage_gib FROM resource_allocations WHERE resource_id=$1",
        )
        .bind(resource.id)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(alloc, (2, 1024, 8));

        let v_status: String =
            sqlx::query_scalar("SELECT status FROM vmid_allocations WHERE vmid=$1")
                .bind(vmid)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(v_status, "allocated");

        let (obs, t_status): (String, String) = sqlx::query_as(
            "SELECT r.observed_state, t.status FROM resources r JOIN tasks t ON t.id=$2 WHERE r.id=$1",
        )
        .bind(resource.id)
        .bind(exec_task.id)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(obs, "running");
        assert_eq!(t_status, "succeeded");

        cleanup_stale_test_task(&pool, exec_task.id).await;
        srv.abort();
    }

    #[tokio::test]
    async fn failed_or_interrupted_apply_checks_remote_state_before_releasing_quota() {
        let _guard = RECONCILE_TEST_LOCK.lock().await;
        let pool = setup_reconcile_pool().await;

        // Case A: apply fails while OpenTofu state is non-empty (indeterminate/partial) -> quota stays active.
        {
            let (tenant, user, project_id) = create_tenant_with_quota(&pool, 2).await;
            let (resource, approval, exec_task, plan_task_id) = propose_plan_and_approve_lxc(
                &pool,
                tenant,
                project_id,
                user,
                2,
                (200..450).collect(),
            )
            .await;
            let vmid = resource.vmid.unwrap();
            let fake_tofu = FakeTofuEnv::new(empty_state_json(), 1);
            fake_tofu.create_saved_plan(resource.id, plan_task_id);
            let mode = std::sync::Arc::new(tokio::sync::RwLock::new(serde_json::json!({
                "kind": "absent",
            })));
            let (url, srv) = spawn_pve_mock(mode.clone(), resource.id, vmid).await;
            let (ro, prov) = build_mock_clients(&url);
            let deps = WorkerDependencies {
                pool: pool.clone(),
                proxmox: ro,
                proxmox_provision: prov,
                tofu: fake_tofu.runner.clone(),
            };
            // Pre-populate non-empty state to verify drift guard refuses blind apply AND keeps quota active.
            fake_tofu.set_state(non_empty_state_json());
            let job = PlatformJob::ExecuteApprovedAction {
                task_id: exec_task.id,
                tenant_id: tenant,
                approval_id: approval.id,
            };
            assert!(execute_job(&job, &deps).await.is_err());

            let q_status: String =
                sqlx::query_scalar("SELECT status FROM quota_reservations WHERE id=$1")
                    .bind(approval.reservation_id.unwrap())
                    .fetch_one(&pool)
                    .await
                    .unwrap();
            assert_eq!(q_status, "active");

            // Competing proposal for 2 vCPUs must be rejected by QuotaExceeded.
            let compete = db::resources::propose_create_resource(
                &pool,
                db::resources::ProposeCreateResourceParams {
                    tenant_id: tenant,
                    project_id,
                    requested_by_user_id: Some(user),
                    requested_by_actor: "user:test".into(),
                    app_env: "development".into(),
                    resource_type: nightly_domain::ResourceType::Lxc,
                    hostname: format!("comp-{}", Uuid::new_v4().simple()),
                    node: "datacenter01".into(),
                    template: "local:vztmpl/alpine.tar.xz".into(),
                    os_type: "alpine".into(),
                    storage_pool: "local-zfs".into(),
                    bridge: "vmbr0".into(),
                    ipv4_cidr: None,
                    ssh_public_key: None,
                    ssh_username: None,
                    cpu_cores: 2,
                    memory_mib: 512,
                    storage_gib: 8,
                    existing_cluster_vmids: (200..450).collect(),
                },
            )
            .await;
            let compete_err = compete.expect_err("competing proposal must exceed quota");
            assert!(matches!(
                nightly_domain::DomainError::from(compete_err),
                nightly_domain::DomainError::QuotaExceeded { .. }
            ));

            let v_status: String =
                sqlx::query_scalar("SELECT status FROM vmid_allocations WHERE vmid=$1")
                    .bind(vmid)
                    .fetch_one(&pool)
                    .await
                    .unwrap();
            assert_eq!(v_status, "reserved");
            cleanup_stale_test_task(&pool, exec_task.id).await;
            srv.abort();
        }

        // Case B: apply fails and both Proxmox (absent) and OpenTofu state (empty) confirm nothing created -> release quota & VMID.
        {
            let (tenant, user, project_id) = create_tenant_with_quota(&pool, 2).await;
            let (resource, approval, exec_task, plan_task_id) = propose_plan_and_approve_lxc(
                &pool,
                tenant,
                project_id,
                user,
                2,
                (200..450).collect(),
            )
            .await;
            let vmid = resource.vmid.unwrap();
            let fake_tofu = FakeTofuEnv::new(empty_state_json(), 1);
            fake_tofu.create_saved_plan(resource.id, plan_task_id);
            let mode = std::sync::Arc::new(tokio::sync::RwLock::new(serde_json::json!({
                "kind": "absent",
            })));
            let (url, srv) = spawn_pve_mock(mode, resource.id, vmid).await;
            let (ro, prov) = build_mock_clients(&url);
            let deps = WorkerDependencies {
                pool: pool.clone(),
                proxmox: ro,
                proxmox_provision: prov,
                tofu: fake_tofu.runner.clone(),
            };
            let job = PlatformJob::ExecuteApprovedAction {
                task_id: exec_task.id,
                tenant_id: tenant,
                approval_id: approval.id,
            };
            assert!(execute_job(&job, &deps).await.is_err());

            let q_status: String =
                sqlx::query_scalar("SELECT status FROM quota_reservations WHERE id=$1")
                    .bind(approval.reservation_id.unwrap())
                    .fetch_one(&pool)
                    .await
                    .unwrap();
            assert_eq!(q_status, "released");

            let (v_status, v_res): (String, Option<Uuid>) =
                sqlx::query_as("SELECT status, resource_id FROM vmid_allocations WHERE vmid=$1")
                    .bind(vmid)
                    .fetch_one(&pool)
                    .await
                    .unwrap();
            assert_eq!(v_status, "released");
            assert_eq!(v_res, None);

            let obs: String =
                sqlx::query_scalar("SELECT observed_state FROM resources WHERE id=$1")
                    .bind(resource.id)
                    .fetch_one(&pool)
                    .await
                    .unwrap();
            assert_eq!(obs, "failed");

            // Confirm the released VMID can be safely reused by a subsequent proposal without 23505.
            let reused = db::resources::propose_create_resource(
                &pool,
                db::resources::ProposeCreateResourceParams {
                    tenant_id: tenant,
                    project_id,
                    requested_by_user_id: Some(user),
                    requested_by_actor: "user:test".into(),
                    app_env: "development".into(),
                    resource_type: nightly_domain::ResourceType::Lxc,
                    hostname: format!("reuse-{}", Uuid::new_v4().simple()),
                    node: "datacenter01".into(),
                    template: "local:vztmpl/alpine.tar.xz".into(),
                    os_type: "alpine".into(),
                    storage_pool: "local-zfs".into(),
                    bridge: "vmbr0".into(),
                    ipv4_cidr: None,
                    ssh_public_key: None,
                    ssh_username: None,
                    cpu_cores: 2,
                    memory_mib: 512,
                    storage_gib: 8,
                    existing_cluster_vmids: (200..450).collect(),
                },
            )
            .await
            .expect("released VMID from uncreated failure must be reusable");
            assert_eq!(reused.resource.vmid, Some(vmid));

            cleanup_stale_test_task(&pool, exec_task.id).await;
            srv.abort();
        }

        // Case C: worker interrupted BEFORE creating guest -> reconciliation runs apply once and succeeds.
        {
            let (tenant, user, project_id) = create_tenant_with_quota(&pool, 2).await;
            let (resource, approval, exec_task, plan_task_id) = propose_plan_and_approve_lxc(
                &pool,
                tenant,
                project_id,
                user,
                2,
                (200..450).collect(),
            )
            .await;
            let vmid = resource.vmid.unwrap();
            sqlx::query(
                "UPDATE tasks SET status='running', attempts=1, started_at=NOW()-INTERVAL '120 seconds', heartbeat_at=NOW()-INTERVAL '120 seconds' WHERE id=$1",
            )
            .bind(exec_task.id)
            .execute(&pool)
            .await
            .unwrap();
            let fake_tofu = FakeTofuEnv::new(empty_state_json(), 0);
            fake_tofu.create_saved_plan(resource.id, plan_task_id);
            let mode = std::sync::Arc::new(tokio::sync::RwLock::new(serde_json::json!({
                "kind": "absent",
            })));
            let (url, srv) = spawn_pve_mock(mode, resource.id, vmid).await;
            let (ro, prov) = build_mock_clients(&url);
            let deps = WorkerDependencies {
                pool: pool.clone(),
                proxmox: ro,
                proxmox_provision: prov,
                tofu: fake_tofu.runner.clone(),
            };
            fake_tofu.set_apply_exit(0);
            assert!(
                reconcile_interrupted_executions(&deps, Duration::from_secs(40))
                    .await
                    .unwrap()
                    >= 1
            );
            assert_eq!(fake_tofu.count_invocations("apply"), 1);
            let q_status: String =
                sqlx::query_scalar("SELECT status FROM quota_reservations WHERE id=$1")
                    .bind(approval.reservation_id.unwrap())
                    .fetch_one(&pool)
                    .await
                    .unwrap();
            assert_eq!(q_status, "committed");
            cleanup_stale_test_task(&pool, exec_task.id).await;
            srv.abort();
        }
    }

    #[tokio::test]
    async fn interrupted_resize_and_delete_reconcile_against_remote_state() {
        let _guard = RECONCILE_TEST_LOCK.lock().await;
        let pool = setup_reconcile_pool().await;
        let (tenant, user, project_id) = create_tenant_with_quota(&pool, 4).await;
        let (resource, create_approval, _create_task, _) =
            propose_plan_and_approve_lxc(&pool, tenant, project_id, user, 1, (200..450).collect())
                .await;
        let vmid = resource.vmid.unwrap();
        db::resources::mark_resource_provisioned(
            &pool,
            tenant,
            resource.id,
            create_approval.reservation_id,
            1,
            1024,
            8,
        )
        .await
        .unwrap();

        // Interrupted resize where Proxmox already has 3 vCPUs -> reconcile without repeating apply.
        let resize_prop = db::resources::propose_resource_action(
            &pool,
            db::resources::ProposeActionParams {
                tenant_id: tenant,
                resource_id: resource.id,
                requested_by_user_id: Some(user),
                requested_by_actor: "user:test".into(),
                action: "resize".into(),
                new_cpu_cores: Some(3),
                new_memory_mib: Some(1024),
                new_storage_gib: Some(8),
            },
        )
        .await
        .unwrap();
        let resize_plan = db::approvals::create_plan_task(&pool, tenant, resize_prop.id, user)
            .await
            .unwrap();
        db::approvals::save_approval_plan_output(
            &pool,
            tenant,
            resize_prop.id,
            resize_plan.id,
            "resize plan",
        )
        .await
        .unwrap();
        let (resize_approved, resize_task) = approve_approval_and_create_task(
            &pool,
            tenant,
            resize_prop.id,
            user,
            None,
            Some(resize_plan.id),
        )
        .await
        .unwrap();
        sqlx::query(
            "UPDATE tasks SET status='running', attempts=1, started_at=NOW()-INTERVAL '120 seconds', heartbeat_at=NOW()-INTERVAL '120 seconds' WHERE id=$1",
        )
        .bind(resize_task.id)
        .execute(&pool)
        .await
        .unwrap();

        let fake_tofu = FakeTofuEnv::new(non_empty_state_json(), 0);
        fake_tofu.create_saved_plan(resource.id, resize_plan.id);
        let mode = std::sync::Arc::new(tokio::sync::RwLock::new(serde_json::json!({
            "kind": "present",
            "cores": 3,
            "memory": 1024,
            "disk": 8,
            "power": "running",
        })));
        let (url, srv) = spawn_pve_mock(mode.clone(), resource.id, vmid).await;
        let (ro, prov) = build_mock_clients(&url);
        let deps = WorkerDependencies {
            pool: pool.clone(),
            proxmox: ro,
            proxmox_provision: prov,
            tofu: fake_tofu.runner.clone(),
        };

        assert!(
            reconcile_interrupted_executions(&deps, Duration::from_secs(40))
                .await
                .unwrap()
                >= 1
        );
        // Only refresh-only may run; saved .tfplan must NOT be re-applied!
        let apply_content = std::fs::read_to_string(&fake_tofu.log_file).unwrap_or_default();
        assert!(
            !apply_content.lines().any(|l| l.contains(".tfplan")),
            "must not re-apply saved plan when remote already matches: {apply_content}"
        );
        let cpu_now: i32 =
            sqlx::query_scalar("SELECT cpu_cores FROM resource_allocations WHERE resource_id=$1")
                .bind(resource.id)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(cpu_now, 3);
        let r_status: String =
            sqlx::query_scalar("SELECT status FROM quota_reservations WHERE id=$1")
                .bind(resize_approved.reservation_id.unwrap())
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(r_status, "committed");
        cleanup_stale_test_task(&pool, resize_task.id).await;

        // Interrupted delete where Proxmox already removed the guest -> mark deleted & release VMID.
        let del_prop = db::resources::propose_resource_action(
            &pool,
            db::resources::ProposeActionParams {
                tenant_id: tenant,
                resource_id: resource.id,
                requested_by_user_id: Some(user),
                requested_by_actor: "user:test".into(),
                action: "delete".into(),
                new_cpu_cores: None,
                new_memory_mib: None,
                new_storage_gib: None,
            },
        )
        .await
        .unwrap();
        let del_plan = db::approvals::create_plan_task(&pool, tenant, del_prop.id, user)
            .await
            .unwrap();
        db::approvals::save_approval_plan_output(
            &pool,
            tenant,
            del_prop.id,
            del_plan.id,
            "destroy plan",
        )
        .await
        .unwrap();
        let (_, del_task) = approve_approval_and_create_task(
            &pool,
            tenant,
            del_prop.id,
            user,
            None,
            Some(del_plan.id),
        )
        .await
        .unwrap();
        sqlx::query(
            "UPDATE tasks SET status='running', attempts=1, started_at=NOW()-INTERVAL '120 seconds', heartbeat_at=NOW()-INTERVAL '120 seconds' WHERE id=$1",
        )
        .bind(del_task.id)
        .execute(&pool)
        .await
        .unwrap();
        *mode.write().await = serde_json::json!({"kind": "absent"});

        assert!(
            reconcile_interrupted_executions(&deps, Duration::from_secs(40))
                .await
                .unwrap()
                >= 1
        );
        let obs: String = sqlx::query_scalar("SELECT observed_state FROM resources WHERE id=$1")
            .bind(resource.id)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(obs, "deleted");
        let (v_status, v_res): (String, Option<Uuid>) =
            sqlx::query_as("SELECT status, resource_id FROM vmid_allocations WHERE vmid=$1")
                .bind(vmid)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(v_status, "released");
        assert_eq!(v_res, None);
        let alloc_exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM resource_allocations WHERE resource_id=$1)",
        )
        .bind(resource.id)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert!(!alloc_exists);
        cleanup_stale_test_task(&pool, del_task.id).await;
        srv.abort();
    }
}
