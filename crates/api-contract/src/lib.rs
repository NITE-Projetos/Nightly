use chrono::{DateTime, Utc};
use nightly_domain::{
    ApprovalRecord, AuditEventRecord, ClusterCatalog, ClusterConnectionStatus, ClusterOverview,
    ManagedResource, Project, ProxmoxGuestSummary, ProxmoxNetworkBridge, ProxmoxNodeSummary,
    ProxmoxStorageSummary, ProxmoxTemplateItem, QuotaLimits, QuotaSummary, QuotaUsage,
    TaskEventRecord, TaskRecord,
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct HealthResponse {
    pub status: String,
    pub service: String,
    pub database_ok: bool,
    pub proxmox_status: String,
    pub timestamp: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ErrorResponse {
    pub code: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AuthConfigResponse {
    pub platform_name: String,
    pub domain: String,
    pub oidc_configured: bool,
    pub oidc_provider: String,
    pub dev_login_enabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct MeResponse {
    pub user_id: Uuid,
    pub email: String,
    pub display_name: String,
    pub tenant_id: Uuid,
    pub tenant_slug: String,
    pub tenant_name: String,
    pub role: String,
    pub csrf_token: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DevLoginRequest {
    pub email: Option<String>,
    pub display_name: Option<String>,
    pub role: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct TenantUserDto {
    pub id: Uuid,
    pub email: String,
    pub display_name: String,
    pub status: String,
    pub role: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct UpdateUserRoleRequest {
    pub role: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct UpdateUserStatusRequest {
    pub status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct UserProjectAccessDto {
    pub project_id: Uuid,
    pub is_owner: bool,
    pub is_member: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ProjectDto {
    pub id: Uuid,
    pub tenant_id: Uuid,
    pub slug: String,
    pub name: String,
    pub description: String,
    pub status: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl From<Project> for ProjectDto {
    fn from(value: Project) -> Self {
        Self {
            id: value.id,
            tenant_id: value.tenant_id,
            slug: value.slug,
            name: value.name,
            description: value.description,
            status: value.status,
            created_at: value.created_at,
            updated_at: value.updated_at,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct CreateProjectRequest {
    pub name: String,
    pub slug: String,
    #[serde(default)]
    pub description: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct QuotaLimitsDto {
    pub max_cpu_cores: i32,
    pub max_memory_mib: i64,
    pub max_storage_gib: i64,
    pub max_vms: i32,
    pub max_lxcs: i32,
    pub max_applications: Option<i32>,
    pub warn_threshold_pct: i32,
    pub critical_threshold_pct: i32,
}

impl From<QuotaLimits> for QuotaLimitsDto {
    fn from(v: QuotaLimits) -> Self {
        Self {
            max_cpu_cores: v.max_cpu_cores,
            max_memory_mib: v.max_memory_mib,
            max_storage_gib: v.max_storage_gib,
            max_vms: v.max_vms,
            max_lxcs: v.max_lxcs,
            max_applications: v.max_applications,
            warn_threshold_pct: v.warn_threshold_pct,
            critical_threshold_pct: v.critical_threshold_pct,
        }
    }
}

impl From<QuotaLimitsDto> for QuotaLimits {
    fn from(v: QuotaLimitsDto) -> Self {
        Self {
            max_cpu_cores: v.max_cpu_cores,
            max_memory_mib: v.max_memory_mib,
            max_storage_gib: v.max_storage_gib,
            max_vms: v.max_vms,
            max_lxcs: v.max_lxcs,
            max_applications: v.max_applications,
            warn_threshold_pct: v.warn_threshold_pct,
            critical_threshold_pct: v.critical_threshold_pct,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct QuotaUsageDto {
    pub cpu_cores: i32,
    pub memory_mib: i64,
    pub storage_gib: i64,
    pub vms: i32,
    pub lxcs: i32,
}

impl From<QuotaUsage> for QuotaUsageDto {
    fn from(v: QuotaUsage) -> Self {
        Self {
            cpu_cores: v.cpu_cores,
            memory_mib: v.memory_mib,
            storage_gib: v.storage_gib,
            vms: v.vms,
            lxcs: v.lxcs,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct QuotaSummaryDto {
    pub tenant_id: Uuid,
    pub limits: QuotaLimitsDto,
    pub allocated: QuotaUsageDto,
    pub reserved: QuotaUsageDto,
    pub is_placeholder: bool,
    pub note: String,
    pub updated_at: DateTime<Utc>,
}

impl From<QuotaSummary> for QuotaSummaryDto {
    fn from(v: QuotaSummary) -> Self {
        Self {
            tenant_id: v.tenant_id,
            limits: v.limits.into(),
            allocated: v.allocated.into(),
            reserved: v.reserved.into(),
            is_placeholder: v.is_placeholder,
            note: v.note,
            updated_at: v.updated_at,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct UpdateQuotaRequest {
    pub max_cpu_cores: i32,
    pub max_memory_mib: i64,
    pub max_storage_gib: i64,
    pub max_vms: i32,
    pub max_lxcs: i32,
    pub warn_threshold_pct: i32,
    pub critical_threshold_pct: i32,
    #[serde(default)]
    pub note: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ReserveQuotaTestRequest {
    pub resource_type: String,
    pub cpu_cores: i32,
    pub memory_mib: i64,
    pub storage_gib: i64,
    pub idempotency_key: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct TaskDto {
    pub id: Uuid,
    pub tenant_id: Uuid,
    pub project_id: Option<Uuid>,
    pub task_type: String,
    pub status: String,
    pub idempotency_key: String,
    pub progress_pct: i32,
    pub attempts: i32,
    pub max_attempts: i32,
    pub result: Option<serde_json::Value>,
    pub error_message: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
}

impl From<TaskRecord> for TaskDto {
    fn from(v: TaskRecord) -> Self {
        Self {
            id: v.id,
            tenant_id: v.tenant_id,
            project_id: v.project_id,
            task_type: v.task_type,
            status: v.status,
            idempotency_key: v.idempotency_key,
            progress_pct: v.progress_pct,
            attempts: v.attempts,
            max_attempts: v.max_attempts,
            result: v.result,
            error_message: v.error_message,
            created_at: v.created_at,
            updated_at: v.updated_at,
            finished_at: v.finished_at,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct TaskEventDto {
    pub id: i64,
    pub task_id: Uuid,
    pub status: String,
    pub progress_pct: i32,
    pub message: String,
    pub created_at: DateTime<Utc>,
}

impl From<TaskEventRecord> for TaskEventDto {
    fn from(v: TaskEventRecord) -> Self {
        Self {
            id: v.id,
            task_id: v.task_id,
            status: v.status,
            progress_pct: v.progress_pct,
            message: v.message,
            created_at: v.created_at,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ReserveQuotaTestResponse {
    pub reservation_id: Uuid,
    pub task: TaskDto,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AuditEventDto {
    pub id: Uuid,
    pub tenant_id: Option<Uuid>,
    pub project_id: Option<Uuid>,
    pub task_id: Option<Uuid>,
    pub actor_kind: String,
    pub actor_id: String,
    pub action: String,
    pub policy_decision: String,
    pub correlation_id: String,
    pub payload: serde_json::Value,
    pub outcome: String,
    pub created_at: DateTime<Utc>,
}

impl From<AuditEventRecord> for AuditEventDto {
    fn from(v: AuditEventRecord) -> Self {
        Self {
            id: v.id,
            tenant_id: v.tenant_id,
            project_id: v.project_id,
            task_id: v.task_id,
            actor_kind: v.actor_kind,
            actor_id: v.actor_id,
            action: v.action,
            policy_decision: v.policy_decision,
            correlation_id: v.correlation_id,
            payload: v.payload,
            outcome: v.outcome,
            created_at: v.created_at,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ProxmoxNodeDto {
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

impl From<ProxmoxNodeSummary> for ProxmoxNodeDto {
    fn from(v: ProxmoxNodeSummary) -> Self {
        Self {
            name: v.name,
            ip_hint: v.ip_hint,
            status: v.status,
            online: v.online,
            cpu_usage_pct: v.cpu_usage_pct,
            cpu_cores: v.cpu_cores,
            memory_used_bytes: v.memory_used_bytes,
            memory_total_bytes: v.memory_total_bytes,
            uptime_seconds: v.uptime_seconds,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ProxmoxGuestDto {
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

impl From<ProxmoxGuestSummary> for ProxmoxGuestDto {
    fn from(v: ProxmoxGuestSummary) -> Self {
        Self {
            vmid: v.vmid,
            name: v.name,
            node: v.node,
            resource_type: v.resource_type,
            status: v.status,
            cpu_usage_pct: v.cpu_usage_pct,
            max_cpu: v.max_cpu,
            memory_used_bytes: v.memory_used_bytes,
            memory_total_bytes: v.memory_total_bytes,
            disk_total_bytes: v.disk_total_bytes,
            uptime_seconds: v.uptime_seconds,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ProxmoxStorageDto {
    pub storage: String,
    pub node: String,
    pub storage_type: Option<String>,
    pub used_bytes: Option<i64>,
    pub total_bytes: Option<i64>,
    pub status: String,
}

impl From<ProxmoxStorageSummary> for ProxmoxStorageDto {
    fn from(v: ProxmoxStorageSummary) -> Self {
        Self {
            storage: v.storage,
            node: v.node,
            storage_type: v.storage_type,
            used_bytes: v.used_bytes,
            total_bytes: v.total_bytes,
            status: v.status,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ClusterOverviewDto {
    pub status: String,
    pub read_only_mode: bool,
    pub active_endpoint: Option<String>,
    pub configured_endpoints: Vec<String>,
    pub cluster_name: Option<String>,
    pub pve_version: Option<String>,
    pub quorate: Option<bool>,
    pub message: Option<String>,
    pub nodes: Vec<ProxmoxNodeDto>,
    pub storages: Vec<ProxmoxStorageDto>,
    pub guests: Vec<ProxmoxGuestDto>,
    pub collected_at: DateTime<Utc>,
}

impl From<ClusterOverview> for ClusterOverviewDto {
    fn from(v: ClusterOverview) -> Self {
        let status = match v.status {
            ClusterConnectionStatus::Connected => "connected",
            ClusterConnectionStatus::Unconfigured => "unconfigured",
            ClusterConnectionStatus::Degraded => "degraded",
        }
        .to_string();
        Self {
            status,
            read_only_mode: v.read_only_mode,
            active_endpoint: v.active_endpoint,
            configured_endpoints: v.configured_endpoints,
            cluster_name: v.cluster_name,
            pve_version: v.pve_version,
            quorate: v.quorate,
            message: v.message,
            nodes: v.nodes.into_iter().map(Into::into).collect(),
            storages: v.storages.into_iter().map(Into::into).collect(),
            guests: v.guests.into_iter().map(Into::into).collect(),
            collected_at: v.collected_at,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AiProviderStatusDto {
    pub id: String,
    pub label: String,
    pub model: String,
    pub local: bool,
    pub configured: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AiToolCallDto {
    pub tool_name: String,
    pub normalized_args: serde_json::Value,
    pub risk_level: String,
    pub policy_decision: String,
    pub result_summary: serde_json::Value,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AiChatRequest {
    pub conversation_id: Option<Uuid>,
    pub project_id: Option<Uuid>,
    pub provider: Option<String>,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AiChatResponse {
    pub conversation_id: Uuid,
    pub provider_used: String,
    pub model_used: String,
    pub assistant_message: String,
    pub tool_calls: Vec<AiToolCallDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AiConversationDto {
    pub id: Uuid,
    pub title: String,
    pub provider: String,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ProxmoxTemplateDto {
    pub volid: String,
    pub node: String,
    pub content_type: String,
    pub format: String,
    pub size_bytes: Option<i64>,
    pub inferred_os_type: String,
}

impl From<ProxmoxTemplateItem> for ProxmoxTemplateDto {
    fn from(v: ProxmoxTemplateItem) -> Self {
        Self {
            volid: v.volid,
            node: v.node,
            content_type: v.content_type,
            format: v.format,
            size_bytes: v.size_bytes,
            inferred_os_type: v.inferred_os_type,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ProxmoxNetworkBridgeDto {
    pub iface: String,
    pub node: String,
    pub active: bool,
    pub cidr: Option<String>,
    pub gateway: Option<String>,
}

impl From<ProxmoxNetworkBridge> for ProxmoxNetworkBridgeDto {
    fn from(v: ProxmoxNetworkBridge) -> Self {
        Self {
            iface: v.iface,
            node: v.node,
            active: v.active,
            cidr: v.cidr,
            gateway: v.gateway,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ClusterCatalogDto {
    pub templates: Vec<ProxmoxTemplateDto>,
    pub bridges: Vec<ProxmoxNetworkBridgeDto>,
    pub storage_pools: Vec<String>,
    pub nodes: Vec<ProxmoxNodeDto>,
    pub message: Option<String>,
    pub collected_at: DateTime<Utc>,
}

impl From<ClusterCatalog> for ClusterCatalogDto {
    fn from(v: ClusterCatalog) -> Self {
        Self {
            templates: v.templates.into_iter().map(Into::into).collect(),
            bridges: v.bridges.into_iter().map(Into::into).collect(),
            storage_pools: v.storage_pools,
            nodes: v.nodes.into_iter().map(Into::into).collect(),
            message: v.message,
            collected_at: v.collected_at,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ProvisioningStatusDto {
    pub provision_token_configured: bool,
    pub provision_token_id: Option<String>,
    pub tofu_available: bool,
    pub state_backend: String,
    pub pg_schema: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ManagedResourceDto {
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

impl From<ManagedResource> for ManagedResourceDto {
    fn from(v: ManagedResource) -> Self {
        Self {
            id: v.id,
            tenant_id: v.tenant_id,
            project_id: v.project_id,
            name: v.name,
            resource_type: v.resource_type,
            vmid: v.vmid,
            node: v.node,
            template: v.template,
            ssh_username: v.ssh_username,
            os_type: v.os_type,
            storage_pool: v.storage_pool,
            bridge: v.bridge,
            cpu_cores: v.cpu_cores,
            memory_mib: v.memory_mib,
            storage_gib: v.storage_gib,
            desired_state: v.desired_state,
            observed_state: v.observed_state,
            tofu_state_key: v.tofu_state_key,
            ipv4_address: v.ipv4_address,
            domain: v.domain,
            last_error: v.last_error,
            created_at: v.created_at,
            updated_at: v.updated_at,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct CreateResourceRequest {
    pub resource_type: String,
    pub hostname: String,
    pub node: String,
    pub template: String,
    pub os_type: Option<String>,
    pub storage_pool: Option<String>,
    pub bridge: Option<String>,
    pub ipv4_cidr: Option<String>,
    /// OpenSSH public key installed in the LXC root account or VM Cloud-Init user.
    pub ssh_public_key: Option<String>,
    /// Cloud-Init user for a VM cloned from a template.
    pub ssh_username: Option<String>,
    pub cpu_cores: i32,
    pub memory_mib: i64,
    pub storage_gib: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ResourceActionRequest {
    pub action: String,
    pub cpu_cores: Option<i32>,
    pub memory_mib: Option<i64>,
    pub storage_gib: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ApprovalDto {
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

impl From<ApprovalRecord> for ApprovalDto {
    fn from(v: ApprovalRecord) -> Self {
        Self {
            id: v.id,
            tenant_id: v.tenant_id,
            project_id: v.project_id,
            resource_id: v.resource_id,
            reservation_id: v.reservation_id,
            requested_by_actor: v.requested_by_actor,
            action_name: v.action_name,
            risk_level: v.risk_level,
            summary: v.summary,
            normalized_params: v.normalized_params,
            plan_task_id: v.plan_task_id,
            plan_output: v.plan_output,
            decision_note: v.decision_note,
            status: v.status,
            decided_by: v.decided_by,
            expires_at: v.expires_at,
            decided_at: v.decided_at,
            created_at: v.created_at,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ProposeResourceResponse {
    pub resource: ManagedResourceDto,
    pub approval: ApprovalDto,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ApprovalDecisionRequest {
    #[serde(default)]
    pub note: String,
    /// ID of the OpenTofu plan task reviewed by the approver.
    pub plan_task_id: Option<Uuid>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ApproveExecutionResponse {
    pub approval: ApprovalDto,
    pub task: TaskDto,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct McpTokenStatusDto {
    pub enabled: bool,
    pub expires_at: Option<DateTime<Utc>>,
    pub scope: Option<String>,
    pub proposals_enabled: bool,
    pub pairing_enabled: bool,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct McpTokenIssuedDto {
    pub token: String,
    pub expires_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct McpOAuthConnectionDto {
    pub id: Uuid,
    pub client_id: String,
    pub created_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
}
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct McpOAuthConnectionsDto {
    pub enabled: bool,
    pub connections: Vec<McpOAuthConnectionDto>,
}
