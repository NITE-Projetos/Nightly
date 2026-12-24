use std::time::Duration;

use apalis::prelude::*;
use apalis_postgres::{Config as ApalisConfig, PostgresStorage};
use async_trait::async_trait;
use nightly_infrastructure::{
    ProxmoxReadOnlyClient,
    db::{
        audit::{NewAuditEvent, record_audit_event},
        quotas::release_reservation,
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
}

impl PlatformJob {
    pub fn task_id(&self) -> Uuid {
        match self {
            PlatformJob::SyncClusterInventory { task_id, .. } => *task_id,
            PlatformJob::ValidateQuotaReservation { task_id, .. } => *task_id,
        }
    }

    pub fn tenant_id(&self) -> Uuid {
        match self {
            PlatformJob::SyncClusterInventory { tenant_id, .. } => *tenant_id,
            PlatformJob::ValidateQuotaReservation { tenant_id, .. } => *tenant_id,
        }
    }
}

#[derive(Debug, Error)]
pub enum QueueError {
    #[error("apalis storage error: {0}")]
    Apalis(String),
    #[error("infrastructure error: {0}")]
    Infra(#[from] nightly_infrastructure::InfraError),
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
                approval_id: None,
                actor_kind: "system",
                actor_id: "nightly-worker",
                action: match &job {
                    PlatformJob::SyncClusterInventory { .. } => "sync_cluster_inventory",
                    PlatformJob::ValidateQuotaReservation { .. } => "validate_quota_reservation",
                },
                policy_decision: "allowed",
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
    }
    Ok(())
}

pub async fn run_worker(pool: PgPool, proxmox: ProxmoxReadOnlyClient) -> Result<(), QueueError> {
    ApalisPostgresQueue::setup(&pool).await?;

    let recovered = recover_stale_tasks(&pool, 15).await?;
    if recovered > 0 {
        tracing::warn!(recovered, "Recovered stale running tasks on worker startup");
    }

    let queue = ApalisPostgresQueue::new(&pool);
    let deps = WorkerDependencies { pool, proxmox };

    tracing::info!(queue = DEFAULT_QUEUE_NAME, "Nightly Apalis worker started");

    WorkerBuilder::new("nightly-worker-1")
        .backend(queue.storage())
        .data(deps)
        .build(process_job)
        .run()
        .await
        .map_err(|err| QueueError::Apalis(err.to_string()))
}
