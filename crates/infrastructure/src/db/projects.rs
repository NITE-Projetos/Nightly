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
