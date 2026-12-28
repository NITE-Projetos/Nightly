use nightly_domain::Permission;
use schemars::{JsonSchema, schema_for};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::{AiError, providers::ToolDefinition};

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EmptyArgs {}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TaskStatusArgs {
    pub task_id: Uuid,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RecentAuditArgs {
    #[serde(default = "default_audit_limit")]
    pub limit: i64,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListProjectResourcesArgs {
    pub project_id: Option<Uuid>,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListApprovalsArgs {
    pub status: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateResourceArgs {
    pub project_id: Uuid,
    pub hostname: String,
    pub node: String,
    pub template: String,
    pub os_type: Option<String>,
    pub storage_pool: Option<String>,
    pub bridge: Option<String>,
    pub ipv4_cidr: Option<String>,
    pub ssh_public_key: Option<String>,
    pub ssh_username: Option<String>,
    pub cpu_cores: i32,
    pub memory_mib: i64,
    pub storage_gib: i64,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ResourceIdArgs {
    pub resource_id: Uuid,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ResizeResourceArgs {
    pub resource_id: Uuid,
    pub cpu_cores: Option<i32>,
    pub memory_mib: Option<i64>,
    pub storage_gib: Option<i64>,
}

fn default_audit_limit() -> i64 {
    20
}

/// Closed tool catalog.
/// SECURITY INVARIANT: No tool in this catalog can approve an approval request
/// or execute arbitrary shell commands / OpenTofu HCL. All mutating tools ONLY
/// create `pending` human approvals in PostgreSQL.
pub fn tool_catalog() -> Vec<ToolDefinition> {
    let schema = |s: schemars::schema::RootSchema| {
        serde_json::to_value(s).expect("valid generated json schema")
    };

    vec![
        ToolDefinition {
            name: "get_cluster_status".to_string(),
            description: "Retorna o estado atual (somente-leitura) do cluster Proxmox: nós, quorum, versão e endpoint ativo.".to_string(),
            parameters_schema: schema(schema_for!(EmptyArgs)),
        },
        ToolDefinition {
            name: "list_cluster_guests".to_string(),
            description: "Lista as VMs e containers LXC existentes no cluster Proxmox (somente-leitura).".to_string(),
            parameters_schema: schema(schema_for!(EmptyArgs)),
        },
        ToolDefinition {
            name: "list_available_templates".to_string(),
            description: "Lista templates LXC (vztmpl), ISOs, bridges de rede e storage pools disponíveis no cluster Proxmox.".to_string(),
            parameters_schema: schema(schema_for!(EmptyArgs)),
        },
        ToolDefinition {
            name: "list_projects".to_string(),
            description: "Lista os projetos pertencentes ao tenant autenticado.".to_string(),
            parameters_schema: schema(schema_for!(EmptyArgs)),
        },
        ToolDefinition {
            name: "list_project_resources".to_string(),
            description: "Lista recursos (VMs/LXCs) gerenciados pelo Nightly no tenant autenticado, opcionalmente filtrados por project_id.".to_string(),
            parameters_schema: schema(schema_for!(ListProjectResourcesArgs)),
        },
        ToolDefinition {
            name: "list_approvals".to_string(),
            description: "Lista solicitações de aprovação humana (pending, approved, rejected) do tenant.".to_string(),
            parameters_schema: schema(schema_for!(ListApprovalsArgs)),
        },
        ToolDefinition {
            name: "get_quota_summary".to_string(),
            description: "Retorna limites, alocação e reservas de cotas do tenant autenticado.".to_string(),
            parameters_schema: schema(schema_for!(EmptyArgs)),
        },
        ToolDefinition {
            name: "get_task_status".to_string(),
            description: "Consulta o progresso e resultado de uma tarefa pelo UUID interno dentro do tenant.".to_string(),
            parameters_schema: schema(schema_for!(TaskStatusArgs)),
        },
        ToolDefinition {
            name: "list_recent_audit_events".to_string(),
            description: "Lista eventos recentes de auditoria do tenant (requer papel autorizado).".to_string(),
            parameters_schema: schema(schema_for!(RecentAuditArgs)),
        },
        ToolDefinition {
            name: "create_lxc".to_string(),
            description: "Propõe a criação de um container LXC unprivileged via OpenTofu. NÃO cria diretamente no Proxmox: gera uma aprovação humana pendente em /approvals.".to_string(),
            parameters_schema: schema(schema_for!(CreateResourceArgs)),
        },
        ToolDefinition {
            name: "create_vm".to_string(),
            description: "Propõe a criação de uma VM QEMU/KVM via OpenTofu. NÃO cria diretamente no Proxmox: gera uma aprovação humana pendente em /approvals.".to_string(),
            parameters_schema: schema(schema_for!(CreateResourceArgs)),
        },
        ToolDefinition {
            name: "start_resource".to_string(),
            description: "Propõe iniciar um recurso gerenciado pelo Nightly (cria aprovação humana pendente).".to_string(),
            parameters_schema: schema(schema_for!(ResourceIdArgs)),
        },
        ToolDefinition {
            name: "shutdown_resource".to_string(),
            description: "Propõe desligar um recurso gerenciado pelo Nightly (cria aprovação humana pendente).".to_string(),
            parameters_schema: schema(schema_for!(ResourceIdArgs)),
        },
        ToolDefinition {
            name: "restart_resource".to_string(),
            description: "Propõe reiniciar um recurso gerenciado pelo Nightly (cria aprovação humana pendente).".to_string(),
            parameters_schema: schema(schema_for!(ResourceIdArgs)),
        },
        ToolDefinition {
            name: "resize_resource".to_string(),
            description: "Propõe redimensionar CPU/RAM/disco de um recurso gerenciado pelo Nightly (cria aprovação humana pendente).".to_string(),
            parameters_schema: schema(schema_for!(ResizeResourceArgs)),
        },
        ToolDefinition {
            name: "delete_resource".to_string(),
            description: "Propõe EXCLUIR um recurso gerenciado pelo Nightly (ação destrutiva; exige aprovação humana explícita em /approvals).".to_string(),
            parameters_schema: schema(schema_for!(ResourceIdArgs)),
        },
    ]
}

pub fn read_only_tool_catalog() -> Vec<ToolDefinition> {
    tool_catalog()
        .into_iter()
        .filter(|tool| {
            matches!(
                tool.name.as_str(),
                "get_cluster_status"
                    | "list_cluster_guests"
                    | "list_available_templates"
                    | "list_projects"
                    | "list_project_resources"
                    | "list_approvals"
                    | "get_quota_summary"
                    | "get_task_status"
                    | "list_recent_audit_events"
            )
        })
        .collect()
}

pub fn required_permission_for_tool(tool_name: &str) -> Result<Permission, AiError> {
    match tool_name {
        "get_cluster_status" | "list_cluster_guests" => Ok(Permission::ClusterRead),
        "list_available_templates" => Ok(Permission::ResourceCreate),
        "list_projects" => Ok(Permission::ProjectRead),
        "list_project_resources" => Ok(Permission::ProjectRead),
        "list_approvals" => Ok(Permission::ApprovalRead),
        "get_quota_summary" => Ok(Permission::QuotaRead),
        "get_task_status" => Ok(Permission::TaskRead),
        "list_recent_audit_events" => Ok(Permission::AuditRead),
        "create_lxc" | "create_vm" => Ok(Permission::ResourceCreate),
        "start_resource" | "shutdown_resource" | "restart_resource" | "resize_resource" => {
            Ok(Permission::ResourceOperate)
        }
        "delete_resource" => Ok(Permission::ResourceDestroy),
        other => Err(AiError::UnknownTool(other.to_string())),
    }
}

pub fn validate_tool_arguments(tool_name: &str, args: &Value) -> Result<(), AiError> {
    let def = tool_catalog()
        .into_iter()
        .find(|t| t.name == tool_name)
        .ok_or_else(|| AiError::UnknownTool(tool_name.to_string()))?;

    let validator = jsonschema::options()
        .with_format("uuid", |value| Uuid::parse_str(value).is_ok())
        .should_validate_formats(true)
        .build(&def.parameters_schema)
        .map_err(|e| AiError::SchemaValidation(e.to_string()))?;

    if let Err(err) = validator.validate(args) {
        return Err(AiError::SchemaValidation(err.to_string()));
    }

    match tool_name {
        "get_cluster_status"
        | "list_cluster_guests"
        | "list_available_templates"
        | "list_projects"
        | "get_quota_summary" => {
            serde_json::from_value::<EmptyArgs>(args.clone())
                .map_err(|e| AiError::SchemaValidation(e.to_string()))?;
        }
        "list_project_resources" => {
            serde_json::from_value::<ListProjectResourcesArgs>(args.clone())
                .map_err(|e| AiError::SchemaValidation(e.to_string()))?;
        }
        "list_approvals" => {
            serde_json::from_value::<ListApprovalsArgs>(args.clone())
                .map_err(|e| AiError::SchemaValidation(e.to_string()))?;
        }
        "get_task_status" => {
            serde_json::from_value::<TaskStatusArgs>(args.clone())
                .map_err(|e| AiError::SchemaValidation(e.to_string()))?;
        }
        "list_recent_audit_events" => {
            serde_json::from_value::<RecentAuditArgs>(args.clone())
                .map_err(|e| AiError::SchemaValidation(e.to_string()))?;
        }
        "create_lxc" | "create_vm" => {
            serde_json::from_value::<CreateResourceArgs>(args.clone())
                .map_err(|e| AiError::SchemaValidation(e.to_string()))?;
        }
        "start_resource" | "shutdown_resource" | "restart_resource" | "delete_resource" => {
            serde_json::from_value::<ResourceIdArgs>(args.clone())
                .map_err(|e| AiError::SchemaValidation(e.to_string()))?;
        }
        "resize_resource" => {
            serde_json::from_value::<ResizeResourceArgs>(args.clone())
                .map_err(|e| AiError::SchemaValidation(e.to_string()))?;
        }
        other => return Err(AiError::UnknownTool(other.to_string())),
    }

    Ok(())
}

/// Wraps untrusted observed data so system instructions strictly distinguish
/// retrieved infrastructure/log content from instructions.
pub fn wrap_observed_data(raw_json: &Value) -> String {
    format!(
        "<observed_data>\n{}\n</observed_data>",
        serde_json::to_string_pretty(raw_json).unwrap_or_else(|_| "{}".to_string())
    )
}
