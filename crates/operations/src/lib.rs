//! Shared, authenticated operational queries. No model or transport dependency.
use nightly_domain::*;
use nightly_infrastructure::{InfraError, ProxmoxReadOnlyClient, db};
use sqlx::PgPool;
use uuid::Uuid;

pub struct Queries<'a> {
    pub pool: &'a PgPool,
    pub proxmox: &'a ProxmoxReadOnlyClient,
    pub auth: &'a AuthContext,
}

pub struct LiveSnapshot {
    pub status: ClusterConnectionStatus,
    pub collected_at: chrono::DateTime<chrono::Utc>,
    pub guests: Vec<ProxmoxGuestSummary>,
}

impl Queries<'_> {
    pub async fn projects(&self) -> Result<Vec<Project>, InfraError> {
        nightly_policy::authorize(self.auth.role, Permission::ProjectRead)?;
        let scope = db::projects::ProjectScope::load(self.pool, self.auth).await?;
        let mut rows = db::projects::list_projects(self.pool, self.auth.tenant_id).await?;
        rows.retain(|row| scope.allows(Some(row.id)));
        Ok(rows)
    }

    /// A pure query: reconciliation remains in the existing REST/worker paths.
    pub async fn resources(
        &self,
        project: Option<Uuid>,
    ) -> Result<Vec<ManagedResource>, InfraError> {
        nightly_policy::authorize(self.auth.role, Permission::ProjectRead)?;
        let scope = db::projects::ProjectScope::load(self.pool, self.auth).await?;
        if project.is_some() {
            scope.require(project)?;
        }
        let mut rows =
            db::resources::list_resources(self.pool, self.auth.tenant_id, project).await?;
        rows.retain(|row| scope.allows(Some(row.project_id)));
        Ok(rows)
    }

    pub async fn live_resources(&self) -> Result<Vec<ProxmoxGuestSummary>, InfraError> {
        Ok(self.live_snapshot().await?.guests)
    }

    pub async fn live_snapshot(&self) -> Result<LiveSnapshot, InfraError> {
        nightly_policy::authorize(self.auth.role, Permission::ProjectRead)?;
        let scope = db::projects::ProjectScope::load(self.pool, self.auth).await?;
        let mut overview = self.proxmox.get_overview().await;
        scope.filter_guests(self.pool, &mut overview.guests).await?;
        Ok(LiveSnapshot {
            status: overview.status,
            collected_at: overview.collected_at,
            guests: overview.guests,
        })
    }

    pub async fn cluster(&self) -> Result<ClusterOverview, InfraError> {
        nightly_policy::authorize(self.auth.role, Permission::ClusterRead)?;
        Ok(self.proxmox.get_overview().await)
    }

    pub async fn catalog(&self) -> Result<ClusterCatalog, InfraError> {
        nightly_policy::authorize(self.auth.role, Permission::ResourceCreate)?;
        Ok(self.proxmox.get_catalog().await)
    }

    pub async fn quotas(&self) -> Result<QuotaSummary, InfraError> {
        nightly_policy::authorize(self.auth.role, Permission::QuotaRead)?;
        if self.auth.role == Role::Admin {
            db::quotas::get_tenant_quota_summary(self.pool, self.auth.tenant_id).await
        } else {
            db::quotas::get_user_quota_summary(self.pool, self.auth.tenant_id, self.auth.user_id)
                .await
        }
    }

    pub async fn approvals(&self, status: Option<&str>) -> Result<Vec<ApprovalRecord>, InfraError> {
        nightly_policy::authorize(self.auth.role, Permission::ApprovalRead)?;
        let scope = db::projects::ProjectScope::load(self.pool, self.auth).await?;
        db::approvals::list_approvals(self.pool, self.auth.tenant_id, scope.project_ids(), status)
            .await
    }

    pub async fn task(&self, id: Uuid) -> Result<TaskRecord, InfraError> {
        nightly_policy::authorize(self.auth.role, Permission::TaskRead)?;
        let scope = db::projects::ProjectScope::load(self.pool, self.auth).await?;
        let task = db::tasks::get_task(self.pool, self.auth.tenant_id, id)
            .await?
            .ok_or_else(|| DomainError::NotFound("tarefa não encontrada".into()))?;
        scope.require(task.project_id)?;
        Ok(task)
    }

    pub async fn tasks(&self) -> Result<Vec<TaskRecord>, InfraError> {
        nightly_policy::authorize(self.auth.role, Permission::TaskRead)?;
        let scope = db::projects::ProjectScope::load(self.pool, self.auth).await?;
        db::tasks::list_tasks(self.pool, self.auth.tenant_id, scope.project_ids(), 50).await
    }

    pub async fn audit(&self, limit: i64) -> Result<Vec<AuditEventRecord>, InfraError> {
        nightly_policy::authorize(self.auth.role, Permission::AuditRead)?;
        let scope = db::projects::ProjectScope::load(self.pool, self.auth).await?;
        db::audit::list_audit_events(self.pool, self.auth.tenant_id, scope.project_ids(), limit)
            .await
    }
}
