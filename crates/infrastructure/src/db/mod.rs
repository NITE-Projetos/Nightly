pub mod ai;
pub mod approvals;
pub mod audit;
pub mod auth;
pub mod external_guests;
pub mod mcp;
pub mod mcp_oauth;
pub mod mcp_pair;
pub mod projects;
pub mod quotas;
pub mod resources;
pub mod tasks;
pub mod vmid;

use sqlx::{PgPool, Row, postgres::PgPoolOptions};
use uuid::Uuid;

use crate::error::InfraError;

pub async fn connect_pool(database_url: &str, max_connections: u32) -> Result<PgPool, InfraError> {
    let pool = PgPoolOptions::new()
        .max_connections(max_connections)
        .connect(database_url)
        .await?;
    Ok(pool)
}

pub async fn run_migrations(pool: &PgPool) -> Result<(), InfraError> {
    sqlx::migrate!("../../migrations").run(pool).await?;
    Ok(())
}

/// Ensures the initial `NITE` tenant and a clearly marked configurable placeholder
/// quota policy exist so local quota tests and dashboards work without inventing
/// cluster hardware capacity.
pub async fn ensure_bootstrap_state(pool: &PgPool) -> Result<Uuid, InfraError> {
    let row = sqlx::query(
        r#"
        INSERT INTO tenants (slug, name, status)
        VALUES ('nite', 'NITE', 'active')
        ON CONFLICT (slug) DO UPDATE SET name = EXCLUDED.name
        RETURNING id
        "#,
    )
    .fetch_one(pool)
    .await?;

    let tenant_id: Uuid = row.get("id");

    // Placeholder initial policy — explicitly flagged so the UI clearly notifies
    // administrators to adjust values after the real cluster capacity inventory.
    sqlx::query(
        r#"
        INSERT INTO quota_policies (
            scope_type, scope_id, tenant_id,
            max_cpu_cores, max_memory_mib, max_storage_gib,
            max_vms, max_lxcs, max_applications,
            warn_threshold_pct, critical_threshold_pct,
            explicit_override, is_placeholder, note
        )
        VALUES (
            'tenant', $1, $1,
            8, 16384, 200,
            2, 5, 10,
            80, 90,
            FALSE, TRUE,
            'Cota inicial mínima: permite um LXC Alpine de 1 vCPU, 512 MiB e 4 GiB; ajuste conforme capacidade do cluster.'
        )
        ON CONFLICT (scope_type, scope_id) DO NOTHING
        "#,
    )
    .bind(tenant_id)
    .execute(pool)
    .await?;

    Ok(tenant_id)
}
