use nightly_domain::{
    Permission, QuotaDelta, QuotaLimits, QuotaPolicyRecord, QuotaUsage, RiskLevel, Role,
};
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum PolicyError {
    #[error("role '{role}' is not authorized for permission '{permission}'")]
    Forbidden { role: String, permission: String },
    #[error(
        "quota exceeded on {dimension}: requested {requested}, available {available}, limit {limit}"
    )]
    QuotaExceeded {
        dimension: &'static str,
        requested: i64,
        available: i64,
        limit: i64,
    },
}

pub fn authorize(role: Role, permission: Permission) -> Result<(), PolicyError> {
    let allowed = match role {
        Role::PlatformAdmin => true,
        Role::TenantAdmin => !matches!(permission, Permission::ResourceDestroy),
        Role::ProjectAdmin => matches!(
            permission,
            Permission::ClusterRead
                | Permission::ProjectRead
                | Permission::ProjectCreate
                | Permission::QuotaRead
                | Permission::QuotaReserve
                | Permission::TaskRead
                | Permission::AuditRead
                | Permission::AiChat
                | Permission::AiToolRead
                | Permission::ResourceCreate
                | Permission::ResourceOperate
                | Permission::ApprovalRead
                | Permission::ApprovalDecide
        ),
        Role::Developer => matches!(
            permission,
            Permission::ClusterRead
                | Permission::ProjectRead
                | Permission::QuotaRead
                | Permission::QuotaReserve
                | Permission::TaskRead
                | Permission::AiChat
                | Permission::AiToolRead
                | Permission::ResourceCreate
                | Permission::ResourceOperate
                | Permission::ApprovalRead
        ),
        Role::Viewer => matches!(
            permission,
            Permission::ClusterRead
                | Permission::ProjectRead
                | Permission::QuotaRead
                | Permission::TaskRead
                | Permission::AiChat
                | Permission::AiToolRead
                | Permission::ApprovalRead
        ),
    };

    if allowed {
        Ok(())
    } else {
        Err(PolicyError::Forbidden {
            role: role.as_str().to_string(),
            permission: format!("{permission:?}"),
        })
    }
}

/// Computes effective quota limits across `platform -> tenant -> user -> project`.
/// Lower scopes cannot exceed higher scopes unless `explicit_override` is true.
pub fn compute_effective_limits(
    platform: Option<&QuotaPolicyRecord>,
    tenant: Option<&QuotaPolicyRecord>,
    user: Option<&QuotaPolicyRecord>,
    project: Option<&QuotaPolicyRecord>,
) -> QuotaLimits {
    let mut effective = match platform.or(tenant).or(user).or(project) {
        Some(base) => base.limits,
        None => {
            return QuotaLimits {
                max_cpu_cores: 0,
                max_memory_mib: 0,
                max_storage_gib: 0,
                max_vms: 0,
                max_lxcs: 0,
                max_applications: Some(0),
                warn_threshold_pct: 80,
                critical_threshold_pct: 90,
            };
        }
    };

    for policy in [platform, tenant, user, project].into_iter().flatten() {
        if policy.explicit_override {
            effective = policy.limits;
        } else {
            effective.max_cpu_cores = effective.max_cpu_cores.min(policy.limits.max_cpu_cores);
            effective.max_memory_mib = effective.max_memory_mib.min(policy.limits.max_memory_mib);
            effective.max_storage_gib =
                effective.max_storage_gib.min(policy.limits.max_storage_gib);
            effective.max_vms = effective.max_vms.min(policy.limits.max_vms);
            effective.max_lxcs = effective.max_lxcs.min(policy.limits.max_lxcs);
            effective.max_applications =
                match (effective.max_applications, policy.limits.max_applications) {
                    (Some(a), Some(b)) => Some(a.min(b)),
                    (Some(a), None) => Some(a),
                    (None, Some(b)) => Some(b),
                    (None, None) => None,
                };
            effective.warn_threshold_pct = policy.limits.warn_threshold_pct;
            effective.critical_threshold_pct = policy.limits.critical_threshold_pct;
        }
    }

    effective
}

pub fn evaluate_reservation(
    effective: &QuotaLimits,
    allocated: &QuotaUsage,
    reserved: &QuotaUsage,
    delta: &QuotaDelta,
) -> Result<(), PolicyError> {
    let checks: [(&'static str, i64, i64, i64); 5] = [
        (
            "cpu_cores",
            effective.max_cpu_cores as i64,
            allocated.cpu_cores as i64 + reserved.cpu_cores as i64,
            delta.cpu_cores as i64,
        ),
        (
            "memory_mib",
            effective.max_memory_mib,
            allocated.memory_mib + reserved.memory_mib,
            delta.memory_mib,
        ),
        (
            "storage_gib",
            effective.max_storage_gib,
            allocated.storage_gib + reserved.storage_gib,
            delta.storage_gib,
        ),
        (
            "vms",
            effective.max_vms as i64,
            allocated.vms as i64 + reserved.vms as i64,
            delta.vms as i64,
        ),
        (
            "lxcs",
            effective.max_lxcs as i64,
            allocated.lxcs as i64 + reserved.lxcs as i64,
            delta.lxcs as i64,
        ),
    ];

    for (dimension, limit, used, requested) in checks {
        if requested > 0 && used + requested > limit {
            let available = (limit - used).max(0);
            return Err(PolicyError::QuotaExceeded {
                dimension,
                requested,
                available,
                limit,
            });
        }
    }

    Ok(())
}

pub fn classify_action(action: &str) -> RiskLevel {
    match action {
        "get_cluster_status"
        | "list_cluster_guests"
        | "list_available_templates"
        | "list_project_resources"
        | "list_approvals"
        | "list_projects"
        | "get_quota_summary"
        | "get_task_status"
        | "list_recent_audit_events" => RiskLevel::Read,
        "sync_cluster_inventory" | "collect_diagnostics" | "validate_quota_reservation" => {
            RiskLevel::Low
        }
        "create_lxc" | "create_vm" | "start_resource" | "shutdown_resource"
        | "restart_resource" | "resize_resource" | "deploy_application" => RiskLevel::Moderate,
        _ => RiskLevel::Destructive,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use uuid::Uuid;

    fn sample_policy(
        scope: &str,
        cpu: i32,
        mem: i64,
        explicit_override: bool,
    ) -> QuotaPolicyRecord {
        QuotaPolicyRecord {
            id: Uuid::new_v4(),
            scope_type: scope.to_string(),
            scope_id: None,
            tenant_id: None,
            limits: QuotaLimits {
                max_cpu_cores: cpu,
                max_memory_mib: mem,
                max_storage_gib: 100,
                max_vms: 2,
                max_lxcs: 5,
                max_applications: Some(10),
                warn_threshold_pct: 80,
                critical_threshold_pct: 90,
            },
            explicit_override,
            is_placeholder: false,
            note: String::new(),
            updated_at: Utc::now(),
        }
    }

    #[test]
    fn rbac_matrix_enforces_boundaries() {
        assert!(authorize(Role::PlatformAdmin, Permission::ResourceDestroy).is_ok());
        assert!(authorize(Role::TenantAdmin, Permission::QuotaWrite).is_ok());
        assert!(authorize(Role::TenantAdmin, Permission::ResourceDestroy).is_err());
        assert!(authorize(Role::ProjectAdmin, Permission::ProjectCreate).is_ok());
        assert!(authorize(Role::ProjectAdmin, Permission::QuotaWrite).is_err());
        assert!(authorize(Role::Developer, Permission::QuotaReserve).is_ok());
        assert!(authorize(Role::Developer, Permission::AuditRead).is_err());
        assert!(authorize(Role::Viewer, Permission::ClusterRead).is_ok());
        assert!(authorize(Role::Viewer, Permission::QuotaReserve).is_err());
        assert!(authorize(Role::Viewer, Permission::ProjectCreate).is_err());
    }

    #[test]
    fn quota_inheritance_takes_minimum_ceiling_without_override() {
        let tenant = sample_policy("tenant", 8, 16384, false);
        let project_higher = sample_policy("project", 16, 32768, false);
        let effective = compute_effective_limits(None, Some(&tenant), None, Some(&project_higher));
        assert_eq!(effective.max_cpu_cores, 8);
        assert_eq!(effective.max_memory_mib, 16384);

        let project_lower = sample_policy("project", 4, 8192, false);
        let effective2 = compute_effective_limits(None, Some(&tenant), None, Some(&project_lower));
        assert_eq!(effective2.max_cpu_cores, 4);
        assert_eq!(effective2.max_memory_mib, 8192);

        let project_override = sample_policy("project", 12, 24576, true);
        let effective3 =
            compute_effective_limits(None, Some(&tenant), None, Some(&project_override));
        assert_eq!(effective3.max_cpu_cores, 12);
        assert_eq!(effective3.max_memory_mib, 24576);
    }

    #[test]
    fn quota_evaluation_reports_exact_exceeded_dimension() {
        let limits = sample_policy("tenant", 6, 8192, false).limits;
        let allocated = QuotaUsage {
            cpu_cores: 4,
            memory_mib: 2048,
            storage_gib: 20,
            vms: 1,
            lxcs: 1,
        };
        let reserved = QuotaUsage {
            cpu_cores: 1,
            memory_mib: 512,
            storage_gib: 10,
            vms: 0,
            lxcs: 1,
        };
        let delta = QuotaDelta {
            cpu_cores: 2,
            memory_mib: 512,
            storage_gib: 5,
            vms: 0,
            lxcs: 1,
        };
        let err = evaluate_reservation(&limits, &allocated, &reserved, &delta).unwrap_err();
        assert_eq!(
            err,
            PolicyError::QuotaExceeded {
                dimension: "cpu_cores",
                requested: 2,
                available: 1,
                limit: 6,
            }
        );
    }

    #[test]
    fn unknown_actions_default_to_destructive_requiring_approval() {
        assert_eq!(classify_action("get_cluster_status"), RiskLevel::Read);
        assert_eq!(classify_action("sync_cluster_inventory"), RiskLevel::Low);
        assert_eq!(classify_action("create_lxc"), RiskLevel::Moderate);
        assert!(classify_action("delete_vm").requires_human_approval());
        assert!(classify_action("some_unknown_tool").requires_human_approval());
    }
}
