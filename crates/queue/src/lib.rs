use std::time::Duration;

use apalis::prelude::*;
use apalis_postgres::{Config as ApalisConfig, PostgresStorage};
use async_trait::async_trait;
use nightly_infrastructure::{
    OpenTofuRunner, ProxmoxProvisionClient, ProxmoxReadOnlyClient, TofuResourceSpec,
    db::{
        approvals::{get_approval, save_approval_plan_output},
        audit::{NewAuditEvent, record_audit_event},
        quotas::release_reservation,
        resources::{
            mark_resource_deleted, mark_resource_provisioned, mark_resource_state,
            record_tofu_state_version,
        },
        tasks::{
            append_task_progress, mark_task_failed, mark_task_running, mark_task_succeeded,
            recover_stale_tasks,
        },
    },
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
        vmid: p["vmid"].as_i64().unwrap_or_default() as i32,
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
        cpu_cores: p["cpu_cores"].as_i64().unwrap_or(1) as i32,
        memory_mib: p["memory_mib"].as_i64().unwrap_or(512),
        storage_gib: p["storage_gib"].as_i64().unwrap_or(8),
    })
}

async fn process_job(job: PlatformJob, deps: Data<WorkerDependencies>) -> Result<(), BoxDynError> {
    let task_id = job.task_id();
    let tenant_id = job.tenant_id();

    if let Err(err) = execute_job(&job, &deps).await {
        let msg = err.to_string();
        let _ = mark_task_failed(&deps.pool, task_id, tenant_id, &msg).await;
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
        return Err(err.into());
    }

    Ok(())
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

            append_task_progress(
                &deps.pool,
                *task_id,
                *tenant_id,
                75,
                &format!(
                    "Snapshot obtido: status={status_label}, nós={}, guests={}.",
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
            let spec = spec_from_approval(&approval)?;

            let plan_text = if approval.action_name == "delete_resource" {
                deps.tofu
                    .plan_destroy(&deps.pool, &deps.proxmox_provision, &spec, *approval_id)
                    .await?
            } else {
                deps.tofu
                    .plan(&deps.pool, &deps.proxmox_provision, &spec, *approval_id)
                    .await?
            };
            save_approval_plan_output(&deps.pool, *tenant_id, *approval_id, &plan_text).await?;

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
            mark_task_running(
                &deps.pool,
                *task_id,
                *tenant_id,
                10,
                "Validando aprovação humana no PostgreSQL...",
            )
            .await?;

            let approval =
                verify_human_approval_guard(&deps.pool, *tenant_id, *approval_id).await?;
            let spec = spec_from_approval(&approval)?;

            append_task_progress(
                &deps.pool,
                *task_id,
                *tenant_id,
                35,
                &format!("Executando '{}' aprovado...", approval.action_name),
            )
            .await?;

            let result = match approval.action_name.as_str() {
                "create_lxc" | "create_vm" | "resize_resource" => {
                    let apply_res = deps
                        .tofu
                        .apply(&deps.pool, &deps.proxmox_provision, &spec, *approval_id)
                        .await;
                    match apply_res {
                        Ok((_output, state_json)) => {
                            if let Some(state) = state_json {
                                let _ = record_tofu_state_version(
                                    &deps.pool,
                                    *tenant_id,
                                    spec.resource_id,
                                    &spec.workspace,
                                    &approval.action_name,
                                    &state,
                                )
                                .await;
                            }
                            mark_resource_provisioned(
                                &deps.pool,
                                *tenant_id,
                                spec.resource_id,
                                approval.reservation_id,
                                spec.cpu_cores,
                                spec.memory_mib,
                                spec.storage_gib,
                            )
                            .await?;
                            serde_json::json!({
                                "action": approval.action_name,
                                "resource_id": spec.resource_id,
                                "vmid": spec.vmid,
                                "workspace": spec.workspace,
                            })
                        }
                        Err(err) => {
                            let msg = err.to_string();
                            let _ = mark_resource_state(
                                &deps.pool,
                                *tenant_id,
                                spec.resource_id,
                                "failed",
                                "failed",
                                Some(&msg),
                            )
                            .await;
                            if approval.action_name != "resize_resource"
                                && let Some(rid) = approval.reservation_id
                            {
                                let _ = release_reservation(&deps.pool, *tenant_id, rid).await;
                            }
                            return Err(err.into());
                        }
                    }
                }
                "start_resource" | "shutdown_resource" | "restart_resource" => {
                    let (base, upid) = deps
                        .proxmox_provision
                        .guest_power_action(
                            &spec.node,
                            &spec.resource_type,
                            spec.vmid,
                            &approval.action_name,
                        )
                        .await?;
                    append_task_progress(
                        &deps.pool,
                        *task_id,
                        *tenant_id,
                        70,
                        &format!("Aguardando conclusão da tarefa Proxmox {upid}..."),
                    )
                    .await?;
                    deps.proxmox_provision
                        .wait_for_upid(&base, &spec.node, &upid, Duration::from_secs(120))
                        .await?;
                    let new_state = match approval.action_name.as_str() {
                        "shutdown_resource" => "stopped",
                        _ => "running",
                    };
                    mark_resource_state(
                        &deps.pool,
                        *tenant_id,
                        spec.resource_id,
                        new_state,
                        new_state,
                        None,
                    )
                    .await?;
                    serde_json::json!({
                        "action": approval.action_name,
                        "resource_id": spec.resource_id,
                        "vmid": spec.vmid,
                        "upid": upid,
                        "state": new_state,
                    })
                }
                "delete_resource" => {
                    let (output, state_json) = deps
                        .tofu
                        .destroy(&deps.pool, &deps.proxmox_provision, &spec, *approval_id)
                        .await?;
                    if let Some(state) = state_json {
                        let _ = record_tofu_state_version(
                            &deps.pool,
                            *tenant_id,
                            spec.resource_id,
                            &spec.workspace,
                            &approval.action_name,
                            &state,
                        )
                        .await;
                    }
                    mark_resource_deleted(&deps.pool, *tenant_id, spec.resource_id).await?;
                    serde_json::json!({
                        "action": "delete_resource",
                        "resource_id": spec.resource_id,
                        "vmid": spec.vmid,
                        "deleted": true,
                        "tofu_output_bytes": output.len(),
                    })
                }
                other => {
                    return Err(QueueError::Unapproved(format!(
                        "ação desconhecida na aprovação: {other}"
                    )));
                }
            };

            mark_task_succeeded(
                &deps.pool,
                *task_id,
                *tenant_id,
                &result,
                "Operação aprovada executada com sucesso.",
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
        pool,
        proxmox,
        proxmox_provision,
        tofu,
    };

    tracing::info!(queue = DEFAULT_QUEUE_NAME, "Nightly Apalis worker started");

    WorkerBuilder::new("nightly-worker-1")
        .backend(queue.storage())
        .data(deps)
        .build(process_job)
        .run()
        .await
        .map_err(|err| QueueError::Apalis(err.to_string()))
}
