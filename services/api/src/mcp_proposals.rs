//! MCP proposal-only tools. No provisioning credentials or approval decisions.
use nightly_application::AppState;
use nightly_domain::{AuthContext, ClusterConnectionStatus, DomainError, Permission, ResourceType};
use nightly_infrastructure::{
    InfraError,
    db::{
        projects::ProjectScope,
        resources::{
            ProposeActionParams, ProposeCreateResourceParams, propose_create_resource,
            propose_resource_action,
        },
    },
};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

pub fn catalog() -> Vec<Value> {
    let create = json!({"type":"object","additionalProperties":false,"properties":{
        "project_id":{"type":"string","format":"uuid"},"hostname":{"type":"string"},
        "node":{"type":"string"},"template":{"type":"string"},"storage_pool":{"type":"string"},
        "bridge":{"type":"string"},"cpu_cores":{"type":"integer","minimum":1},
        "memory_mib":{"type":"integer","minimum":1},"storage_gib":{"type":"integer","minimum":1},
        "ssh_public_key":{"type":"string"},"ssh_username":{"type":"string"}},
        "required":["project_id","hostname","node","template","storage_pool","bridge","cpu_cores","memory_mib","storage_gib"]});
    let action = json!({"type":"object","additionalProperties":false,"properties":{"resource_id":{"type":"string","format":"uuid"}},"required":["resource_id"]});
    let mut resize = action.clone();
    for key in ["cpu_cores", "memory_mib", "storage_gib"] {
        resize["properties"][key] = json!({"type":"integer","minimum":1});
    }
    let mut items = vec![
        json!({"name":"list_provisioning_options","description":"Lista opcoes de provisionamento, sem inventario global de VMs/LXC ou enderecos de rede.","inputSchema":{"type":"object","properties":{},"additionalProperties":false},"annotations":{"readOnlyHint":true,"destructiveHint":false,"idempotentHint":true,"openWorldHint":false}}),
    ];
    for (name, desc, schema, destructive) in [
        (
            "propose_create_lxc",
            "Solicita criacao de LXC com DHCP",
            create.clone(),
            false,
        ),
        (
            "propose_create_vm",
            "Solicita criacao de VM com DHCP",
            create,
            false,
        ),
        (
            "propose_start_resource",
            "Solicita ligar recurso",
            action.clone(),
            false,
        ),
        (
            "propose_shutdown_resource",
            "Solicita desligar recurso",
            action.clone(),
            true,
        ),
        (
            "propose_restart_resource",
            "Solicita reiniciar recurso",
            action.clone(),
            true,
        ),
        (
            "propose_resize_resource",
            "Solicita redimensionar recurso",
            resize,
            true,
        ),
        (
            "propose_delete_resource",
            "Solicita excluir recurso",
            action,
            true,
        ),
    ] {
        items.push(json!({"name":name,"description":format!("{desc}. Cria apenas proposta pendente; exige aprovacao humana no portal Nightly."),"inputSchema":schema,"annotations":{"readOnlyHint":false,"destructiveHint":destructive,"idempotentHint":false,"openWorldHint":false}}));
    }
    items
}

pub fn external_catalog() -> Vec<Value> {
    let args = json!({"type":"object","additionalProperties":false,
        "properties":{"vmid":{"type":"integer","minimum":100},"node":{"type":"string"},
            "resource_type":{"type":"string","enum":["vm","lxc"]}},
        "required":["vmid","node","resource_type"]});
    [
        ("propose_start_external_guest", "Ligar", false),
        ("propose_shutdown_external_guest", "Desligar", true),
        ("propose_restart_external_guest", "Reiniciar", true),
    ].into_iter().map(|(name,label,destructive)| json!({
        "name":name,"description":format!("{label} uma VM/LXC existente fora dos projetos. Somente para administrador NITE; cria proposta pendente, sem executar. Use VMID, tipo e nó de list_live_resources."),
        "inputSchema":args.clone(),"annotations":{"readOnlyHint":false,"destructiveHint":destructive,"idempotentHint":false,"openWorldHint":false}
    })).collect()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ExternalArgs {
    vmid: i32,
    node: String,
    resource_type: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Empty {}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Create {
    project_id: Uuid,
    hostname: String,
    node: String,
    template: String,
    storage_pool: String,
    bridge: String,
    cpu_cores: i32,
    memory_mib: i64,
    storage_gib: i64,
    ssh_public_key: Option<String>,
    ssh_username: Option<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Action {
    resource_id: Uuid,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Resize {
    resource_id: Uuid,
    cpu_cores: Option<i32>,
    memory_mib: Option<i64>,
    storage_gib: Option<i64>,
}

fn decode<T: serde::de::DeserializeOwned>(value: Value) -> Result<T, InfraError> {
    serde_json::from_value(value)
        .map_err(|_| DomainError::Validation("argumentos invalidos".into()).into())
}
fn invalid() -> InfraError {
    DomainError::Validation("opcao de provisionamento invalida".into()).into()
}

fn approval_view(a: nightly_domain::ApprovalRecord) -> Value {
    json!({"approval_id":a.id,"project_id":a.project_id,"resource_id":a.resource_id,
        "action":a.action_name,"status":a.status,"risk_level":a.risk_level,"expires_at":a.expires_at,
        "message":"Proposta registrada. Nenhuma operacao executada. Revise e aprove no portal Nightly."})
}

pub async fn execute(
    state: &AppState,
    auth: &AuthContext,
    name: &str,
    args: Value,
) -> Result<Value, InfraError> {
    // Defense in depth: caller checks the token scope; this checks the feature flag.
    if !state.config.mcp_proposals_enabled {
        return Err(DomainError::Forbidden("propostas MCP desabilitadas".into()).into());
    }
    if let Some(action) = name
        .strip_prefix("propose_")
        .filter(|s| nightly_infrastructure::db::external_guests::is_external_action(s))
    {
        if !nightly_infrastructure::db::mcp_pair::can_access_cluster(auth) {
            return Err(DomainError::Forbidden("acesso administrativo necessário".into()).into());
        }
        let a: ExternalArgs = decode(args)?;
        let target = state
            .proxmox
            .external_guest_target(&a.node, &a.resource_type, a.vmid)
            .await?;
        let approval = nightly_infrastructure::db::external_guests::propose(
            &state.pool,
            auth,
            action,
            &target,
        )
        .await?;
        let mut response = approval_view(approval);
        response["target"] = json!({"vmid":target.vmid,"node":target.node,"type":target.resource_type,"name":target.name});
        return Ok(response);
    }
    if name == "list_provisioning_options" {
        let _: Empty = decode(args)?;
        nightly_policy::authorize(auth.role, Permission::ResourceCreate)?;
        let c = state.proxmox.get_catalog().await;
        return Ok(
            json!({"nodes":c.nodes.iter().filter(|n| n.online).map(|n| &n.name).collect::<Vec<_>>(),
            "templates":c.templates.iter().filter(|t| matches!(t.content_type.as_str(),"vztmpl"|"vm-template")).map(|t| json!({"template":t.volid,"node":t.node,"type":t.content_type,"os_type":t.inferred_os_type,"size_bytes":t.size_bytes})).collect::<Vec<_>>(),
            "storage_pools":c.storage_pools,
            "bridges":c.bridges.iter().filter(|b| b.active).map(|b| json!({"node":b.node,"bridge":b.iface})).collect::<Vec<_>>() }),
        );
    }
    let scope = ProjectScope::load(&state.pool, auth).await?;
    let actor = format!("mcp:{}", auth.user_id);
    if matches!(name, "propose_create_lxc" | "propose_create_vm") {
        let a: Create = decode(args)?;
        nightly_policy::authorize(auth.role, Permission::ResourceCreate)?;
        scope.require(Some(a.project_id))?;
        let vm = name == "propose_create_vm";
        let overview = state.proxmox.get_overview().await;
        if !matches!(overview.status, ClusterConnectionStatus::Connected) {
            return Err(DomainError::Conflict("cluster indisponivel".into()).into());
        }
        let c = state.proxmox.get_catalog().await;
        let t = c
            .templates
            .iter()
            .find(|t| {
                t.node == a.node
                    && t.volid == a.template
                    && t.content_type == if vm { "vm-template" } else { "vztmpl" }
            })
            .ok_or_else(invalid)?;
        if !c.nodes.iter().any(|n| n.name == a.node && n.online)
            || !overview
                .storages
                .iter()
                .any(|s| s.node == a.node && s.storage == a.storage_pool && s.status == "available")
            || !c
                .bridges
                .iter()
                .any(|b| b.node == a.node && b.iface == a.bridge && b.active)
        {
            return Err(invalid());
        }
        if vm {
            nightly_domain::validate_vm_template_selection(
                &c,
                &a.node,
                &a.template,
                a.storage_gib,
            )?;
        }
        let result = propose_create_resource(
            &state.pool,
            ProposeCreateResourceParams {
                tenant_id: auth.tenant_id,
                project_id: a.project_id,
                requested_by_user_id: Some(auth.user_id),
                requested_by_actor: actor,
                app_env: state.config.app_env.clone(),
                resource_type: if vm {
                    ResourceType::Vm
                } else {
                    ResourceType::Lxc
                },
                hostname: a.hostname,
                node: a.node,
                template: a.template,
                os_type: t.inferred_os_type.clone(),
                storage_pool: a.storage_pool,
                bridge: a.bridge,
                ipv4_cidr: None,
                ssh_public_key: a.ssh_public_key,
                ssh_username: a.ssh_username,
                cpu_cores: a.cpu_cores,
                memory_mib: a.memory_mib,
                storage_gib: a.storage_gib,
                existing_cluster_vmids: overview.guests.iter().map(|g| g.vmid).collect(),
            },
        )
        .await?;
        return Ok(approval_view(result.approval));
    }
    let (action, perm) = match name {
        "propose_start_resource" => ("start", Permission::ResourceOperate),
        "propose_shutdown_resource" => ("shutdown", Permission::ResourceOperate),
        "propose_restart_resource" => ("restart", Permission::ResourceOperate),
        "propose_resize_resource" => ("resize", Permission::ResourceOperate),
        "propose_delete_resource" => ("delete", Permission::ResourceDestroy),
        _ => return Err(DomainError::Forbidden("ferramenta indisponivel".into()).into()),
    };
    nightly_policy::authorize(auth.role, perm)?;
    let (resource_id, cpu, memory, storage) = if action == "resize" {
        let a: Resize = decode(args)?;
        if a.cpu_cores.is_none() && a.memory_mib.is_none() && a.storage_gib.is_none() {
            return Err(invalid());
        }
        (a.resource_id, a.cpu_cores, a.memory_mib, a.storage_gib)
    } else {
        (decode::<Action>(args)?.resource_id, None, None, None)
    };
    scope.require_resource(&state.pool, resource_id).await?;
    Ok(approval_view(
        propose_resource_action(
            &state.pool,
            ProposeActionParams {
                tenant_id: auth.tenant_id,
                resource_id,
                requested_by_user_id: Some(auth.user_id),
                requested_by_actor: actor,
                action: action.into(),
                new_cpu_cores: cpu,
                new_memory_mib: memory,
                new_storage_gib: storage,
            },
        )
        .await?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn no_direct_execution_or_approval_tools() {
        let c = catalog();
        assert_eq!(c.len(), 8);
        assert_eq!(
            c.iter()
                .filter(|t| t["annotations"]["readOnlyHint"] == false)
                .count(),
            7
        );
        assert!(
            c.iter()
                .all(|t| t["inputSchema"]["additionalProperties"] == false)
        );
        assert!(decode::<Action>(json!({"resource_id":Uuid::nil(),"approve":true})).is_err());
        assert!(
            decode::<Resize>(json!({"resource_id":Uuid::nil(),"tenant_id":Uuid::nil()})).is_err()
        );
    }
}
