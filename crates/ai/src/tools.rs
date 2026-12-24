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

fn default_audit_limit() -> i64 {
    20
}

pub fn read_only_tool_catalog() -> Vec<ToolDefinition> {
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
            name: "list_projects".to_string(),
            description: "Lista os projetos pertencentes ao tenant autenticado.".to_string(),
            parameters_schema: schema(schema_for!(EmptyArgs)),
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
    ]
}

pub fn required_permission_for_tool(tool_name: &str) -> Result<Permission, AiError> {
    match tool_name {
        "get_cluster_status" | "list_cluster_guests" => Ok(Permission::ClusterRead),
        "list_projects" => Ok(Permission::ProjectRead),
        "get_quota_summary" => Ok(Permission::QuotaRead),
        "get_task_status" => Ok(Permission::TaskRead),
        "list_recent_audit_events" => Ok(Permission::AuditRead),
        other => Err(AiError::UnknownTool(other.to_string())),
    }
}

pub fn validate_tool_arguments(tool_name: &str, args: &Value) -> Result<(), AiError> {
    let def = read_only_tool_catalog()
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
        "get_cluster_status" | "list_cluster_guests" | "list_projects" | "get_quota_summary" => {
            serde_json::from_value::<EmptyArgs>(args.clone())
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
