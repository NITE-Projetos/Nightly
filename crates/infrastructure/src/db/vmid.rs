use std::collections::HashSet;

use nightly_domain::{DomainError, ResourceType};
use sqlx::{Postgres, Row, Transaction};
use uuid::Uuid;

use crate::error::InfraError;

pub async fn allocate_next_vmid(
    tx: &mut Transaction<'_, Postgres>,
    tenant_id: Uuid,
    resource_type: ResourceType,
    existing_cluster_vmids: &[i64],
) -> Result<i32, InfraError> {
    let (range_start, range_end) = match resource_type {
        ResourceType::Vm => (100i32, 199i32),
        ResourceType::Lxc => (200i32, 499i32),
    };

    // Serialize VMID allocation across concurrent workers/requests
    sqlx::query("SELECT pg_advisory_xact_lock(77001)")
        .execute(&mut **tx)
        .await?;

    let rows = sqlx::query(
        r#"
        SELECT vmid FROM vmid_allocations
        WHERE status IN ('reserved', 'allocated')
        "#,
    )
    .fetch_all(&mut **tx)
    .await?;

    let mut used: HashSet<i32> = rows.into_iter().map(|r| r.get::<i32, _>("vmid")).collect();
    for vmid in existing_cluster_vmids {
        if let Ok(v) = i32::try_from(*vmid) {
            used.insert(v);
        }
    }

    let candidate = (range_start..=range_end)
        .find(|id| !used.contains(id))
        .ok_or_else(|| {
            DomainError::Conflict(format!(
                "no available VMID in range {range_start}..={range_end}"
            ))
        })?;

    sqlx::query(
        r#"
        INSERT INTO vmid_allocations (vmid, resource_type, tenant_id, status)
        VALUES ($1, $2, $3, 'reserved')
        "#,
    )
    .bind(candidate)
    .bind(resource_type.as_str())
    .bind(tenant_id)
    .execute(&mut **tx)
    .await?;

    Ok(candidate)
}
