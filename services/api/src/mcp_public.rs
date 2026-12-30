//! Deliberately separate anonymous MCP: no AuthContext, SQL, tenant or mutation access.
use crate::mcp::{VERSION, VERSIONS, error, origin_allowed, rpc, tool};
use axum::{
    body::Bytes,
    extract::State,
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use nightly_application::AppState;
use nightly_domain::ClusterConnectionStatus;
use serde_json::{Value, json};
use std::{
    future::Future,
    time::{Duration, Instant},
};
use tokio::sync::Mutex;

const STATUS_TTL: Duration = Duration::from_secs(60);
// Cache only the sanitized public projection, not inventory or credentials.
static STATUS_CACHE: Mutex<Option<(Instant, Value)>> = Mutex::const_new(None);

fn catalog() -> Value {
    let empty = json!({"type":"object","additionalProperties":false,"properties":{}});
    json!([
        tool(
            "get_public_platform_info",
            "Informacoes publicas sobre a plataforma Nightly e seus limites de acesso.",
            empty.clone()
        ),
        tool(
            "get_public_datacenter_status",
            "Estado geral da conexao de monitoramento do Nightly com o datacenter, sem inventario ou detalhes internos.",
            empty.clone()
        ),
        tool(
            "list_public_services",
            "Lista os pontos de acesso publicamente documentados do Nightly.",
            empty
        ),
    ])
}

fn status_projection(status: ClusterConnectionStatus) -> Value {
    let status = match status {
        ClusterConnectionStatus::Connected => "available",
        ClusterConnectionStatus::Degraded | ClusterConnectionStatus::Unconfigured => "unavailable",
    };
    json!({"monitoring":status,"scope":"monitoring_connection_only","cache_ttl_seconds":60})
}

async fn public_status(state: &AppState) -> Value {
    // The mutex serializes refreshes; anonymous requests cannot trigger parallel
    // Proxmox polling. Timeout/failure is also cached to prevent retry storms.
    let mut cache = STATUS_CACHE.lock().await;
    if let Some((time, value)) = cache.as_ref()
        && time.elapsed() < STATUS_TTL
    {
        return value.clone();
    }
    let mut value =
        match tokio::time::timeout(Duration::from_secs(8), state.proxmox.get_overview()).await {
            Ok(overview) => status_projection(overview.status),
            Err(_) => status_projection(ClusterConnectionStatus::Degraded),
        };
    value["checked_at"] = json!(chrono::Utc::now());
    *cache = Some((Instant::now(), value.clone()));
    value
}

fn gate(enabled: bool, headers: &HeaderMap, origin: &str) -> Result<(), StatusCode> {
    if !enabled {
        Err(StatusCode::NOT_FOUND)
    } else if !origin_allowed(headers, origin) {
        Err(StatusCode::FORBIDDEN)
    } else {
        Ok(())
    }
}

pub async fn no_stream(State(state): State<AppState>, headers: HeaderMap) -> Response {
    match gate(
        state.config.mcp_public_enabled,
        &headers,
        &state.config.frontend_origin,
    ) {
        Ok(()) => (StatusCode::METHOD_NOT_ALLOWED, [(header::ALLOW, "POST")]).into_response(),
        Err(status) => status.into_response(),
    }
}

pub async fn handle(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    if let Err(status) = gate(
        state.config.mcp_public_enabled,
        &headers,
        &state.config.frontend_origin,
    ) {
        return status.into_response();
    }
    if body.len() > 16 * 1024 {
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    }
    if !headers
        .get(header::CONTENT_TYPE)
        .and_then(|h| h.to_str().ok())
        .is_some_and(|h| h.split(';').next() == Some("application/json"))
    {
        return StatusCode::UNSUPPORTED_MEDIA_TYPE.into_response();
    }
    let version = headers.get("mcp-protocol-version");
    if version.is_some_and(|v| !v.to_str().ok().is_some_and(|v| VERSIONS.contains(&v))) {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let message: Value = match serde_json::from_slice(&body) {
        Ok(value) => value,
        Err(_) => return error(Value::Null, -32700, "Parse error"),
    };
    dispatch(message, || public_status(&state)).await
}

async fn dispatch<F, Fut>(msg: Value, status: F) -> Response
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = Value>,
{
    let id = msg.get("id").cloned().unwrap_or(Value::Null);
    if msg.get("jsonrpc").and_then(Value::as_str) != Some("2.0")
        || (!id.is_null() && !id.is_string() && !id.is_i64() && !id.is_u64())
    {
        return error(Value::Null, -32600, "Invalid Request");
    }
    let Some(method) = msg.get("method").and_then(Value::as_str) else {
        return error(id, -32600, "Invalid Request");
    };
    if id.is_null() {
        return if msg.get("id").is_none() && method.starts_with("notifications/") {
            StatusCode::ACCEPTED.into_response()
        } else {
            error(Value::Null, -32600, "Invalid Request")
        };
    }
    match method {
        "initialize" => {
            let Some(requested) = msg
                .pointer("/params/protocolVersion")
                .and_then(Value::as_str)
            else {
                return error(id, -32602, "Invalid params");
            };
            let negotiated = if VERSIONS.contains(&requested) {
                requested
            } else {
                VERSION
            };
            rpc(
                id,
                json!({"protocolVersion":negotiated,"capabilities":{"tools":{"listChanged":false}},"serverInfo":{"name":"nightly-public","version":"0.1.0"},"instructions":"Public, read-only information. No account, private resources or operations are available."}),
            )
        }
        "ping" => rpc(id, json!({})),
        "tools/list" => rpc(id, json!({"tools":catalog()})),
        "tools/call" => {
            let Some(name) = msg.pointer("/params/name").and_then(Value::as_str) else {
                return error(id, -32602, "Invalid params");
            };
            if msg
                .pointer("/params/arguments")
                .is_some_and(|v| !v.as_object().is_some_and(|o| o.is_empty()))
            {
                return error(id, -32602, "Invalid params");
            }
            let data = match name {
                "get_public_platform_info" => {
                    json!({"name":"Nightly","description":"Plataforma PaaS do NITE para projetos academicos.","access":"anonymous_read_only","private_mcp":"/mcp","public_mcp":"/mcp/public"})
                }
                "get_public_datacenter_status" => status().await,
                "list_public_services" => {
                    json!({"services":[{"name":"Portal Nightly","path":"/","authentication":"account_required_for_private_features"},{"name":"MCP publico","path":"/mcp/public","authentication":"none"},{"name":"MCP privado","path":"/mcp","authentication":"required"}]})
                }
                _ => return error(id, -32602, "Unknown tool"),
            };
            // Text content is compatible with all negotiated protocol versions.
            tracing::info!(tool = name, "Public MCP tool called");
            rpc(
                id,
                json!({"content":[{"type":"text","text":data.to_string()}],"isError":false}),
            )
        }
        _ => error(id, -32601, "Method not found"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    async fn response_json(response: Response) -> Value {
        serde_json::from_slice(
            &axum::body::to_bytes(response.into_body(), 16384)
                .await
                .unwrap(),
        )
        .unwrap()
    }
    async fn no_status() -> Value {
        panic!("must not query Proxmox")
    }
    #[tokio::test]
    async fn anonymous_handshake_and_static_tools_do_not_query_infrastructure() {
        let initialization = response_json(dispatch(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}), no_status).await).await;
        assert_eq!(
            initialization["result"]["serverInfo"]["name"],
            "nightly-public"
        );
        assert_eq!(initialization["result"]["protocolVersion"], "2025-06-18");
        assert_eq!(
            dispatch(
                json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
                no_status
            )
            .await
            .status(),
            StatusCode::ACCEPTED
        );
        for name in ["get_public_platform_info", "list_public_services"] {
            let result = response_json(dispatch(json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":{}}}), no_status).await).await;
            assert_eq!(result["result"]["isError"], false);
        }
        let result = response_json(
            dispatch(json!({"jsonrpc":"2.0","id":1,"method":"ping"}), no_status).await,
        )
        .await;
        assert_eq!(result["result"], json!({}));
    }
    #[tokio::test]
    async fn public_catalog_has_only_explicit_read_tools() {
        let response = response_json(
            dispatch(
                json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}),
                no_status,
            )
            .await,
        )
        .await;
        let tools = response["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 3);
        assert!(tools.iter().all(
            |t| t["annotations"]["readOnlyHint"] == true && t.get("securitySchemes").is_none()
        ));
    }
    #[tokio::test]
    async fn private_tools_and_injected_arguments_are_rejected() {
        for name in [
            "list_projects",
            "list_project_resources",
            "list_live_resources",
            "get_quota_summary",
            "get_task_status",
            "list_tasks",
            "list_approvals",
            "list_provisioning_options",
            "propose_create_lxc",
            "propose_create_vm",
            "propose_start_resource",
            "propose_shutdown_resource",
            "propose_restart_resource",
            "propose_resize_resource",
            "propose_delete_resource",
            "propose_start_external_guest",
            "propose_shutdown_external_guest",
            "propose_restart_external_guest",
        ] {
            let response = response_json(dispatch(json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":{}}}), no_status).await).await;
            assert_eq!(response["error"]["code"], -32602, "{name}");
        }
        let response = response_json(dispatch(json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"get_public_datacenter_status","arguments":{"node":"internal"}}}), no_status).await).await;
        assert_eq!(response["error"]["code"], -32602);
    }
    #[tokio::test]
    async fn status_returns_only_public_projection() {
        let response = response_json(dispatch(json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"get_public_datacenter_status","arguments":{}}}), || async { status_projection(ClusterConnectionStatus::Connected) }).await).await;
        let payload: Value =
            serde_json::from_str(response["result"]["content"][0]["text"].as_str().unwrap())
                .unwrap();
        assert_eq!(
            payload,
            json!({"monitoring":"available","scope":"monitoring_connection_only","cache_ttl_seconds":60})
        );
        assert_eq!(
            status_projection(ClusterConnectionStatus::Unconfigured)["monitoring"],
            "unavailable"
        );
        assert_eq!(
            status_projection(ClusterConnectionStatus::Degraded)["monitoring"],
            "unavailable"
        );
    }
    #[test]
    fn disabled_by_default_and_rejects_foreign_browser_origin() {
        let mut headers = HeaderMap::new();
        assert_eq!(
            gate(false, &headers, "https://nightly.nite.tec.br"),
            Err(StatusCode::NOT_FOUND)
        );
        assert!(gate(true, &headers, "https://nightly.nite.tec.br").is_ok());
        headers.insert(header::ORIGIN, "https://other.example".parse().unwrap());
        assert_eq!(
            gate(true, &headers, "https://nightly.nite.tec.br"),
            Err(StatusCode::FORBIDDEN)
        );
    }
}
