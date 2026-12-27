use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Admin,
    User,
}

impl Role {
    pub fn as_str(&self) -> &'static str {
        match self {
            Role::Admin => "admin",
            Role::User => "user",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "admin" => Some(Role::Admin),
            "user" => Some(Role::User),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Permission {
    ClusterRead,
    ClusterSync,
    ProjectRead,
    ProjectCreate,
    QuotaRead,
    QuotaWrite,
    QuotaReserve,
    TaskRead,
    AuditRead,
    AiChat,
    AiToolRead,
    ResourceCreate,
    ResourceOperate,
    ResourceDestroy,
    ApprovalRead,
    ApprovalDecide,
    UserManage,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RiskLevel {
    Read,
    Low,
    Moderate,
    Destructive,
}

impl RiskLevel {
    pub fn as_str(&self) -> &'static str {
        match self {
            RiskLevel::Read => "read",
            RiskLevel::Low => "low",
            RiskLevel::Moderate => "moderate",
            RiskLevel::Destructive => "destructive",
        }
    }

    pub fn requires_human_approval(&self) -> bool {
        matches!(self, RiskLevel::Destructive)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResourceType {
    Lxc,
    Vm,
}

impl ResourceType {
    pub fn as_str(&self) -> &'static str {
        match self {
            ResourceType::Lxc => "lxc",
            ResourceType::Vm => "vm",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    Queued,
    Running,
    Succeeded,
    Failed,
    Cancelled,
}

impl TaskStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            TaskStatus::Queued => "queued",
            TaskStatus::Running => "running",
            TaskStatus::Succeeded => "succeeded",
            TaskStatus::Failed => "failed",
            TaskStatus::Cancelled => "cancelled",
        }
    }

    pub fn is_terminal(&self) -> bool {
        matches!(
            self,
            TaskStatus::Succeeded | TaskStatus::Failed | TaskStatus::Cancelled
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuthContext {
    pub user_id: Uuid,
    pub email: String,
    pub display_name: String,
    pub tenant_id: Uuid,
    pub tenant_slug: String,
    pub tenant_name: String,
    pub role: Role,
    pub session_id: Uuid,
    pub csrf_token: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Project {
    pub id: Uuid,
    pub tenant_id: Uuid,
    pub slug: String,
    pub name: String,
    pub description: String,
    pub status: String,
    pub created_by: Option<Uuid>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuotaLimits {
    pub max_cpu_cores: i32,
    pub max_memory_mib: i64,
    pub max_storage_gib: i64,
    pub max_vms: i32,
    pub max_lxcs: i32,
    pub max_applications: Option<i32>,
    pub warn_threshold_pct: i32,
    pub critical_threshold_pct: i32,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuotaUsage {
    pub cpu_cores: i32,
    pub memory_mib: i64,
    pub storage_gib: i64,
    pub vms: i32,
    pub lxcs: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuotaDelta {
    pub cpu_cores: i32,
    pub memory_mib: i64,
    pub storage_gib: i64,
    pub vms: i32,
    pub lxcs: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuotaPolicyRecord {
    pub id: Uuid,
    pub scope_type: String,
    pub scope_id: Option<Uuid>,
    pub tenant_id: Option<Uuid>,
    pub limits: QuotaLimits,
    pub explicit_override: bool,
    pub is_placeholder: bool,
    pub note: String,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuotaSummary {
    pub tenant_id: Uuid,
    pub limits: QuotaLimits,
    pub allocated: QuotaUsage,
    pub reserved: QuotaUsage,
    pub is_placeholder: bool,
    pub note: String,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskRecord {
    pub id: Uuid,
    pub tenant_id: Uuid,
    pub project_id: Option<Uuid>,
    pub requested_by: Option<Uuid>,
    pub task_type: String,
    pub status: String,
    pub idempotency_key: String,
    pub priority: i32,
    pub progress_pct: i32,
    pub attempts: i32,
    pub max_attempts: i32,
    pub payload: serde_json::Value,
    pub result: Option<serde_json::Value>,
    pub error_message: Option<String>,
    pub heartbeat_at: Option<DateTime<Utc>>,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskEventRecord {
    pub id: i64,
    pub task_id: Uuid,
    pub tenant_id: Uuid,
    pub status: String,
    pub progress_pct: i32,
    pub message: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditEventRecord {
    pub id: Uuid,
    pub tenant_id: Option<Uuid>,
    pub project_id: Option<Uuid>,
    pub resource_id: Option<Uuid>,
    pub task_id: Option<Uuid>,
    pub approval_id: Option<Uuid>,
    pub actor_kind: String,
    pub actor_id: String,
    pub action: String,
    pub policy_decision: String,
    pub correlation_id: String,
    pub payload: serde_json::Value,
    pub outcome: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClusterConnectionStatus {
    Connected,
    Unconfigured,
    Degraded,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProxmoxNodeSummary {
    pub name: String,
    pub ip_hint: Option<String>,
    pub status: String,
    pub online: bool,
    pub cpu_usage_pct: Option<f64>,
    pub cpu_cores: Option<i64>,
    pub memory_used_bytes: Option<i64>,
    pub memory_total_bytes: Option<i64>,
    pub uptime_seconds: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProxmoxGuestSummary {
    pub vmid: i64,
    pub name: String,
    pub node: String,
    pub resource_type: String,
    pub status: String,
    pub cpu_usage_pct: Option<f64>,
    pub max_cpu: Option<i64>,
    pub memory_used_bytes: Option<i64>,
    pub memory_total_bytes: Option<i64>,
    pub disk_total_bytes: Option<i64>,
    pub uptime_seconds: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProxmoxStorageSummary {
    pub storage: String,
    pub node: String,
    pub storage_type: Option<String>,
    pub used_bytes: Option<i64>,
    pub total_bytes: Option<i64>,
    pub status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClusterOverview {
    pub status: ClusterConnectionStatus,
    pub read_only_mode: bool,
    pub active_endpoint: Option<String>,
    pub configured_endpoints: Vec<String>,
    pub cluster_name: Option<String>,
    pub pve_version: Option<String>,
    pub quorate: Option<bool>,
    pub message: Option<String>,
    pub nodes: Vec<ProxmoxNodeSummary>,
    pub storages: Vec<ProxmoxStorageSummary>,
    pub guests: Vec<ProxmoxGuestSummary>,
    pub collected_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProxmoxTemplateItem {
    pub volid: String,
    pub node: String,
    pub content_type: String,
    pub format: String,
    pub size_bytes: Option<i64>,
    pub inferred_os_type: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProxmoxNetworkBridge {
    pub iface: String,
    pub node: String,
    pub active: bool,
    pub cidr: Option<String>,
    pub gateway: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClusterCatalog {
    pub templates: Vec<ProxmoxTemplateItem>,
    pub bridges: Vec<ProxmoxNetworkBridge>,
    pub storage_pools: Vec<String>,
    pub nodes: Vec<ProxmoxNodeSummary>,
    pub message: Option<String>,
    pub collected_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ManagedResource {
    pub id: Uuid,
    pub tenant_id: Uuid,
    pub project_id: Uuid,
    pub name: String,
    pub resource_type: String,
    pub vmid: Option<i32>,
    pub node: Option<String>,
    pub template: String,
    pub ssh_username: Option<String>,
    pub os_type: String,
    pub storage_pool: String,
    pub bridge: String,
    pub cpu_cores: i32,
    pub memory_mib: i64,
    pub storage_gib: i64,
    pub desired_state: String,
    pub observed_state: String,
    pub tofu_state_key: Option<String>,
    pub ipv4_address: Option<String>,
    pub domain: Option<String>,
    pub last_error: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApprovalRecord {
    pub id: Uuid,
    pub tenant_id: Uuid,
    pub project_id: Option<Uuid>,
    pub resource_id: Option<Uuid>,
    pub reservation_id: Option<Uuid>,
    pub requested_by_actor: String,
    pub action_name: String,
    pub risk_level: String,
    pub summary: String,
    pub normalized_params: serde_json::Value,
    pub plan_task_id: Option<Uuid>,
    pub plan_output: Option<String>,
    pub decision_note: Option<String>,
    pub status: String,
    pub decided_by: Option<Uuid>,
    pub expires_at: DateTime<Utc>,
    pub decided_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, thiserror::Error)]
pub enum DomainError {
    #[error("unauthorized: {0}")]
    Unauthorized(String),
    #[error("forbidden: {0}")]
    Forbidden(String),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("conflict: {0}")]
    Conflict(String),
    #[error("validation error: {0}")]
    Validation(String),
    #[error(
        "quota exceeded on {dimension}: requested {requested}, available {available}, limit {limit}"
    )]
    QuotaExceeded {
        dimension: String,
        requested: i64,
        available: i64,
        limit: i64,
    },
    #[error("internal error: {0}")]
    Internal(String),
}

pub fn validate_vm_template_selection(
    catalog: &ClusterCatalog,
    node: &str,
    template: &str,
    storage_gib: i64,
) -> Result<(), DomainError> {
    let selected = catalog
        .templates
        .iter()
        .find(|item| {
            item.node == node && item.volid == template && item.content_type == "vm-template"
        })
        .ok_or_else(|| {
            DomainError::Validation("selecione um template de VM disponível no nó escolhido".into())
        })?;
    if selected
        .size_bytes
        .is_some_and(|size| storage_gib.saturating_mul(1024 * 1024 * 1024) < size)
    {
        return Err(DomainError::Validation(
            "disco solicitado é menor que o disco do template".into(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod vm_template_validation_tests {
    use super::*;

    #[test]
    fn vm_template_must_match_node_and_fit_disk() {
        let catalog = ClusterCatalog {
            templates: vec![ProxmoxTemplateItem {
                volid: "vm-template:900".into(),
                node: "node-a".into(),
                content_type: "vm-template".into(),
                format: "vm".into(),
                size_bytes: Some(20 * 1024 * 1024 * 1024),
                inferred_os_type: "debian".into(),
            }],
            bridges: vec![],
            storage_pools: vec![],
            nodes: vec![],
            message: None,
            collected_at: Utc::now(),
        };
        assert!(validate_vm_template_selection(&catalog, "node-a", "vm-template:900", 20).is_ok());
        assert!(validate_vm_template_selection(&catalog, "node-a", "vm-template:900", 19).is_err());
        assert!(validate_vm_template_selection(&catalog, "node-b", "vm-template:900", 20).is_err());
        assert!(validate_vm_template_selection(&catalog, "node-a", "vm-template:901", 20).is_err());
    }
}
