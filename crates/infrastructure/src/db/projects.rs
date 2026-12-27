use nightly_domain::Project;
use sqlx::{PgPool, Row, postgres::PgRow};
use uuid::Uuid;

use crate::error::InfraError;

fn map_project(row: PgRow) -> Project {
    Project {
        id: row.get("id"),
        tenant_id: row.get("tenant_id"),
        slug: row.get("slug"),
        name: row.get("name"),
        description: row.get("description"),
        status: row.get("status"),
        created_by: row.get("created_by"),
        created_at: row.get("created_at"),
        updated_at: row.get("updated_at"),
    }
}

pub async fn create_project(
    pool: &PgPool,
    tenant_id: Uuid,
    slug: &str,
    name: &str,
    description: &str,
    created_by: Option<Uuid>,
) -> Result<Project, InfraError> {
    let row = sqlx::query(
        r#"
        INSERT INTO projects (tenant_id, slug, name, description, created_by)
        VALUES ($1, $2, $3, $4, $5)
        RETURNING id, tenant_id, slug, name, description, status, created_by, created_at, updated_at
        "#,
    )
    .bind(tenant_id)
    .bind(slug)
    .bind(name)
    .bind(description)
    .bind(created_by)
    .fetch_one(pool)
    .await?;

    Ok(map_project(row))
}

pub async fn list_projects(pool: &PgPool, tenant_id: Uuid) -> Result<Vec<Project>, InfraError> {
    let rows = sqlx::query(
        r#"
        SELECT id, tenant_id, slug, name, description, status, created_by, created_at, updated_at
        FROM projects
        WHERE tenant_id = $1
        ORDER BY created_at DESC
        "#,
    )
    .bind(tenant_id)
    .fetch_all(pool)
    .await?;

    Ok(rows.into_iter().map(map_project).collect())
}

pub async fn get_project(
    pool: &PgPool,
    tenant_id: Uuid,
    project_id: Uuid,
) -> Result<Option<Project>, InfraError> {
    let row = sqlx::query(
        r#"
        SELECT id, tenant_id, slug, name, description, status, created_by, created_at, updated_at
        FROM projects
        WHERE tenant_id = $1 AND id = $2
        "#,
    )
    .bind(tenant_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await?;

    Ok(row.map(map_project))
}

/// Tenant role determines allowed operations; ownership or membership determines their scope.
pub struct ProjectScope {
    projects: Option<std::collections::HashSet<Uuid>>,
    tenant_id: Uuid,
}

impl ProjectScope {
    pub async fn load(
        pool: &PgPool,
        auth: &nightly_domain::AuthContext,
    ) -> Result<Self, InfraError> {
        use nightly_domain::Role;
        let projects = if auth.role == Role::Admin {
            None
        } else {
            let ids = sqlx::query_scalar::<_,Uuid>(
                "SELECT id FROM projects WHERE tenant_id=$1 AND created_by=$2
                 UNION SELECT project_id FROM project_memberships WHERE tenant_id=$1 AND user_id=$2"
            ).bind(auth.tenant_id).bind(auth.user_id).fetch_all(pool).await?;
            Some(ids.into_iter().collect())
        };
        Ok(Self {
            projects,
            tenant_id: auth.tenant_id,
        })
    }

    pub fn project_ids(&self) -> Option<Vec<Uuid>> {
        self.projects
            .as_ref()
            .map(|ids| ids.iter().copied().collect())
    }

    pub fn allows(&self, project_id: Option<Uuid>) -> bool {
        self.projects
            .as_ref()
            .is_none_or(|ids| project_id.is_some_and(|id| ids.contains(&id)))
    }

    pub fn require(&self, project_id: Option<Uuid>) -> Result<(), InfraError> {
        if self.allows(project_id) {
            Ok(())
        } else {
            Err(nightly_domain::DomainError::NotFound("projeto indisponível".into()).into())
        }
    }

    pub async fn require_resource(
        &self,
        pool: &PgPool,
        resource_id: Uuid,
    ) -> Result<(), InfraError> {
        let project: Uuid =
            sqlx::query_scalar("SELECT project_id FROM resources WHERE tenant_id=$1 AND id=$2")
                .bind(self.tenant_id)
                .bind(resource_id)
                .fetch_one(pool)
                .await?;
        self.require(Some(project))
    }
    pub async fn require_approval(
        &self,
        pool: &PgPool,
        approval_id: Uuid,
    ) -> Result<(), InfraError> {
        let project =
            sqlx::query_scalar("SELECT project_id FROM approvals WHERE tenant_id=$1 AND id=$2")
                .bind(self.tenant_id)
                .bind(approval_id)
                .fetch_one(pool)
                .await?;
        self.require(project)
    }

    pub async fn filter_guests(
        &self,
        pool: &PgPool,
        guests: &mut Vec<nightly_domain::ProxmoxGuestSummary>,
    ) -> Result<(), InfraError> {
        let rows: Vec<(i32,String,String,String,Uuid)> = sqlx::query_as(
            "SELECT r.vmid,r.node,r.resource_type,r.name,r.project_id FROM resources r
             JOIN vmid_allocations a ON a.resource_id=r.id AND a.vmid=r.vmid AND a.tenant_id=r.tenant_id
             WHERE r.tenant_id=$1 AND a.status='allocated' AND r.node IS NOT NULL"
        ).bind(self.tenant_id).fetch_all(pool).await?;
        guests.retain(|g| {
            rows.iter().any(|(id, node, kind, name, p)| {
                i64::from(*id) == g.vmid
                    && node == &g.node
                    && name == &g.name
                    && (kind == &g.resource_type || (kind == "vm" && g.resource_type == "qemu"))
                    && self.allows(Some(*p))
            })
        });
        Ok(())
    }
}

pub async fn set_project_membership(
    pool: &PgPool,
    auth: &nightly_domain::AuthContext,
    project: Uuid,
    user: Uuid,
    grant: bool,
) -> Result<(), InfraError> {
    use nightly_domain::{DomainError, Role};
    if auth.role != Role::Admin {
        return Err(
            DomainError::Forbidden("permissão para administrar membros necessária".into()).into(),
        );
    }
    let mut tx = pool.begin().await?;
    let owner: Option<Uuid> = sqlx::query_scalar(
        "SELECT created_by FROM projects WHERE tenant_id=$1 AND id=$2 FOR UPDATE",
    )
    .bind(auth.tenant_id)
    .bind(project)
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query("SELECT 1 FROM tenant_memberships WHERE tenant_id=$1 AND user_id=$2 FOR KEY SHARE")
        .bind(auth.tenant_id)
        .bind(user)
        .fetch_one(&mut *tx)
        .await?;
    if !grant && owner == Some(user) {
        return Err(DomainError::Conflict("o criador mantém acesso ao projeto".into()).into());
    }
    let query = if grant {
        "INSERT INTO project_memberships (tenant_id,project_id,user_id) VALUES ($1,$2,$3) ON CONFLICT DO NOTHING"
    } else {
        "DELETE FROM project_memberships WHERE tenant_id=$1 AND project_id=$2 AND user_id=$3"
    };
    let change = sqlx::query(query)
        .bind(auth.tenant_id)
        .bind(project)
        .bind(user)
        .execute(&mut *tx)
        .await?;
    if change.rows_affected() > 0 {
        sqlx::query("INSERT INTO audit_events (tenant_id,project_id,actor_kind,actor_id,action,policy_decision,correlation_id,payload,outcome)
            VALUES ($1,$2,'user',$3,$4,'allowed',$5,jsonb_build_object('user_id',$6::uuid),'succeeded')")
            .bind(auth.tenant_id).bind(project).bind(auth.user_id.to_string())
            .bind(if grant {"project_member_added"} else {"project_member_removed"})
            .bind(Uuid::new_v4().to_string()).bind(user).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    Ok(())
}

#[derive(Debug, Clone)]
pub struct UserProjectAccess {
    pub project_id: Uuid,
    pub is_owner: bool,
    pub is_member: bool,
}

pub async fn list_user_project_access(
    pool: &PgPool,
    tenant_id: Uuid,
    user_id: Uuid,
) -> Result<Vec<UserProjectAccess>, InfraError> {
    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM tenant_memberships WHERE tenant_id=$1 AND user_id=$2)",
    )
    .bind(tenant_id)
    .bind(user_id)
    .fetch_one(pool)
    .await?;
    if !exists {
        return Err(nightly_domain::DomainError::NotFound(
            "usuário não encontrado no tenant".into(),
        )
        .into());
    }
    let rows = sqlx::query(
        "SELECT p.id AS project_id, COALESCE(p.created_by=$2,FALSE) AS is_owner,
                (pm.user_id IS NOT NULL) AS is_member
         FROM projects p LEFT JOIN project_memberships pm
           ON pm.tenant_id=p.tenant_id AND pm.project_id=p.id AND pm.user_id=$2
         WHERE p.tenant_id=$1 ORDER BY p.name",
    )
    .bind(tenant_id)
    .bind(user_id)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| UserProjectAccess {
            project_id: row.get("project_id"),
            is_owner: row.get("is_owner"),
            is_member: row.get("is_member"),
        })
        .collect())
}
