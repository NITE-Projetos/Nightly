mod mcp;
mod mcp_oauth;
mod mcp_pair;
mod mcp_proposals;
mod mcp_public;
mod oidc;
mod routes;

use std::path::PathBuf;
use std::time::Duration;

use anyhow::Result;
use axum::{
    Json, Router,
    http::{HeaderName, HeaderValue, Method, StatusCode, header},
    routing::{get, post, put},
};
use nightly_ai::AiOrchestrator;
use nightly_api_contract::*;
use nightly_application::{AppConfig, AppState};
use nightly_infrastructure::{OpenTofuRunner, ProxmoxProvisionClient, ProxmoxReadOnlyClient, db};
use nightly_observability::{init_metrics, init_tracing};
use nightly_queue::ApalisPostgresQueue;
use tokio::net::TcpListener;
use tower_http::{
    cors::CorsLayer, limit::RequestBodyLimitLayer, timeout::TimeoutLayer, trace::TraceLayer,
};
use utoipa::OpenApi;

#[derive(OpenApi)]
#[openapi(
    info(
        title = "Nightly PaaS API",
        version = "0.1.0",
        description = "Control plane API for Nightly (nightly.nite.tec.br) — Delivery 1 (Read-Only Proxmox, OIDC Entra ID, Quotas, Tasks, Hybrid AI, Audit)."
    ),
    paths(
        routes::health,
        routes::auth_config,
        routes::dev_login,
        routes::logout,
        routes::me,
        routes::admin_users_list,
        routes::admin_user_role_update,
        routes::admin_user_status_update,
        routes::admin_user_projects_list,
        routes::admin_user_quotas_get,
        routes::admin_user_quotas_update,
        routes::cluster_overview,
        routes::cluster_catalog,
        routes::cluster_sync,
        routes::provisioning_status,
        routes::resources_list,
        routes::resources_live,
        routes::project_resources_list,
        routes::project_resources_propose,
        routes::resource_action_propose,
        routes::approvals_list,
        routes::approvals_plan,
        routes::approvals_approve,
        routes::approvals_reject,
        routes::projects_list,
        routes::projects_create,
        routes::projects_get,
        routes::project_member_add,
        routes::project_member_remove,
        routes::quotas_get,
        routes::admin_quotas_update,
        routes::quotas_reserve_test,
        routes::tasks_list,
        routes::tasks_get,
        routes::ai_providers,
        routes::ai_conversations_list,
        routes::ai_chat,
        routes::audit_list,
        mcp::token_status,
        mcp::issue_token,
        mcp::issue_proposal_token,
        mcp::revoke_token,
        mcp_oauth::connections,
        mcp_oauth::revoke_connection,
    ),
    components(schemas(
        HealthResponse,
        ErrorResponse,
        AuthConfigResponse,
        MeResponse,
        DevLoginRequest,
        TenantUserDto,
        UpdateUserRoleRequest,
        UpdateUserStatusRequest,
        UserProjectAccessDto,
        ProjectDto,
        CreateProjectRequest,
        QuotaLimitsDto,
        QuotaUsageDto,
        QuotaSummaryDto,
        UpdateQuotaRequest,
        ReserveQuotaTestRequest,
        ReserveQuotaTestResponse,
        TaskDto,
        TaskEventDto,
        AuditEventDto,
        ProxmoxNodeDto,
        ProxmoxGuestDto,
        ProxmoxStorageDto,
        ClusterOverviewDto,
        ProxmoxTemplateDto,
        ProxmoxNetworkBridgeDto,
        ClusterCatalogDto,
        ProvisioningStatusDto,
        ManagedResourceDto,
        CreateResourceRequest,
        ResourceActionRequest,
        ApprovalDto,
        ProposeResourceResponse,
        ApprovalDecisionRequest,
        ApproveExecutionResponse,
        AiProviderStatusDto,
        AiToolCallDto,
        AiChatRequest,
        AiChatResponse,
        AiConversationDto,
        McpTokenStatusDto,
        McpTokenIssuedDto,
        McpOAuthConnectionDto,
        McpOAuthConnectionsDto,
    ))
)]
struct ApiDoc;

async fn openapi_json() -> Json<utoipa::openapi::OpenApi> {
    Json(ApiDoc::openapi())
}

#[tokio::main]
async fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().collect();
    if let Some(idx) = args.iter().position(|a| a == "--export-openapi") {
        let target = args
            .get(idx + 1)
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("openapi.json"));
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let json = serde_json::to_string_pretty(&ApiDoc::openapi())?;
        std::fs::write(&target, json)?;
        println!("Exported OpenAPI spec to {}", target.display());
        return Ok(());
    }

    let _ = dotenvy::dotenv();
    let config = AppConfig::from_env()?;
    init_tracing("nightly_api", config.json_logs);
    let metrics_handle = init_metrics();

    let pool = db::connect_pool(&config.database_url, 20).await?;
    db::run_migrations(&pool).await?;
    if args.iter().any(|arg| arg == "--migrate-only") {
        println!("Database migrations are up to date.");
        return Ok(());
    }
    let default_tenant_id = db::ensure_bootstrap_state(&pool).await?;
    let promoted = db::auth::ensure_bootstrap_admin_role(
        &pool,
        default_tenant_id,
        &config.bootstrap_admin_email,
    )
    .await?;
    if promoted > 0 {
        tracing::info!(
            promoted_count = promoted,
            "Promoted existing bootstrap admin user to admin"
        );
    }
    ApalisPostgresQueue::setup(&pool).await?;

    let proxmox = ProxmoxReadOnlyClient::new(config.proxmox.clone())?;
    let proxmox_provision = ProxmoxProvisionClient::new(config.proxmox_provision.clone())?;
    let tofu = OpenTofuRunner::new(config.tofu.clone());
    let queue = ApalisPostgresQueue::new(&pool);
    let ai = AiOrchestrator::from_config(config.ai.clone(), config.app_env.clone());

    tracing::info!(
        bind = %config.api_bind,
        env = %config.app_env,
        dev_login = config.is_dev_login_enabled(),
        oidc_configured = config.entra.is_configured(),
        proxmox_ro_configured = config.proxmox.is_token_configured(),
        proxmox_provision_configured = config.proxmox_provision.is_configured(),
        tofu_available = tofu.is_bin_available(),
        tofu_backend = %config.tofu.state_backend,
        "Starting Nightly API server (Delivery 2 — Provisioning gated by Human Approvals)"
    );

    let state = AppState {
        config: config.clone(),
        pool,
        default_tenant_id,
        proxmox,
        proxmox_provision,
        tofu,
        queue,
        ai,
    };

    let allowed_origin = config
        .frontend_origin
        .parse::<HeaderValue>()
        .unwrap_or_else(|_| HeaderValue::from_static("http://localhost:3000"));

    let cors = CorsLayer::new()
        .allow_origin(allowed_origin)
        .allow_credentials(true)
        .allow_methods([
            Method::GET,
            Method::POST,
            Method::PUT,
            Method::PATCH,
            Method::DELETE,
            Method::OPTIONS,
        ])
        .allow_headers([
            header::CONTENT_TYPE,
            header::ACCEPT,
            HeaderName::from_static("x-csrf-token"),
        ]);

    let metrics_handle_clone = metrics_handle.clone();
    let app = Router::new()
        .route("/.well-known/oauth-protected-resource/mcp", get(mcp_oauth::protected_resource))
        .route("/.well-known/oauth-protected-resource", get(mcp_oauth::protected_resource))
        .route("/.well-known/oauth-authorization-server", get(mcp_oauth::metadata))
        .route("/api/v1/mcp/oauth/authorize", get(mcp_oauth::authorize))
        .route("/api/v1/mcp/oauth/entra/callback", get(mcp_oauth::entra_callback))
        .route("/api/v1/mcp/oauth/consent", post(mcp_oauth::consent))
        .route("/api/v1/mcp/oauth/token", post(mcp_oauth::token))
        .route("/api/v1/mcp/oauth/revoke", post(mcp_oauth::revoke))
        .route("/api/v1/mcp/oauth/connections", get(mcp_oauth::connections))
        .route("/api/v1/mcp/oauth/connections/{id}", axum::routing::delete(mcp_oauth::revoke_connection))
        .route("/api/v1/mcp/pair/start", post(mcp_pair::start))
        .route("/api/v1/mcp/pair/status", get(mcp_pair::status))
        .route("/api/v1/mcp/pair/poll", post(mcp_pair::poll))
        .route("/api/v1/mcp/pair/authorize", get(mcp_pair::authorize).post(mcp_pair::approve))
        .route("/api/v1/mcp/pair/connections", get(mcp_pair::connections).post(mcp_pair::revoke))
        .route("/api/v1/mcp/pair/guide", get(mcp_pair::guide))
        .route("/api/v1/mcp/pair/client.py", get(mcp_pair::client))

        .route(
            "/mcp",
            post(mcp::handle).get(mcp::no_stream).delete(mcp::no_stream),
        )
        .route(
            "/mcp/public",
            post(mcp_public::handle).get(mcp_public::no_stream).delete(mcp_public::no_stream),
        )
        .route("/api/v1/mcp/token/proposals", post(mcp::issue_proposal_token))
        .route(
            "/api/v1/mcp/token",
            get(mcp::token_status)
                .post(mcp::issue_token)
                .delete(mcp::revoke_token),
        )
        .route("/api/v1/health", get(routes::health))
        .route("/api/v1/openapi.json", get(openapi_json))
        .route(
            "/metrics",
            get(move |headers| routes::metrics_endpoint(headers, metrics_handle_clone.clone())),
        )
        .route("/api/v1/auth/config", get(routes::auth_config))
        .route("/api/v1/auth/oidc/login", get(routes::oidc_login))
        .route("/api/v1/auth/oidc/callback", get(routes::oidc_callback))
        .route("/api/v1/auth/dev-login", post(routes::dev_login))
        .route("/api/v1/auth/logout", post(routes::logout))
        .route("/api/v1/me", get(routes::me))
        .route("/api/v1/admin/users", get(routes::admin_users_list))
        .route(
            "/api/v1/admin/users/{user_id}/status",
            put(routes::admin_user_status_update),
        )
        .route(
            "/api/v1/admin/users/{user_id}/projects",
            get(routes::admin_user_projects_list),
        )
        .route(
            "/api/v1/admin/users/{user_id}/role",
            put(routes::admin_user_role_update),
        )
        .route(
            "/api/v1/admin/users/{user_id}/quotas",
            get(routes::admin_user_quotas_get).put(routes::admin_user_quotas_update),
        )
        .route("/api/v1/cluster/overview", get(routes::cluster_overview))
        .route("/api/v1/cluster/catalog", get(routes::cluster_catalog))
        .route("/api/v1/cluster/sync", post(routes::cluster_sync))
        .route(
            "/api/v1/provisioning/status",
            get(routes::provisioning_status),
        )
        .route("/api/v1/resources", get(routes::resources_list))
        .route("/api/v1/resources/live", get(routes::resources_live))
        .route(
            "/api/v1/resources/{resource_id}/actions",
            post(routes::resource_action_propose),
        )
        .route("/api/v1/approvals", get(routes::approvals_list))
        .route(
            "/api/v1/approvals/{approval_id}/plan",
            post(routes::approvals_plan),
        )
        .route(
            "/api/v1/approvals/{approval_id}/approve",
            post(routes::approvals_approve),
        )
        .route(
            "/api/v1/approvals/{approval_id}/reject",
            post(routes::approvals_reject),
        )
        .route(
            "/api/v1/projects",
            get(routes::projects_list).post(routes::projects_create),
        )
        .route(
            "/api/v1/projects/{project_id}/members/{user_id}",
            put(routes::project_member_add).delete(routes::project_member_remove),
        )
        .route("/api/v1/projects/{project_id}", get(routes::projects_get))
        .route(
            "/api/v1/projects/{project_id}/resources",
            get(routes::project_resources_list).post(routes::project_resources_propose),
        )
        .route("/api/v1/quotas", get(routes::quotas_get))
        .route("/api/v1/admin/quotas", put(routes::admin_quotas_update))
        .route(
            "/api/v1/projects/{project_id}/quotas/reserve-test",
            post(routes::quotas_reserve_test),
        )
        .route("/api/v1/tasks", get(routes::tasks_list))
        .route("/api/v1/tasks/{task_id}", get(routes::tasks_get))
        .route(
            "/api/v1/tasks/{task_id}/events",
            get(routes::tasks_events_sse),
        )
        .route("/api/v1/ai/providers", get(routes::ai_providers))
        .route(
            "/api/v1/ai/conversations",
            get(routes::ai_conversations_list),
        )
        .route("/api/v1/ai/chat", post(routes::ai_chat))
        .route("/api/v1/audit", get(routes::audit_list))
        .layer(RequestBodyLimitLayer::new(1024 * 1024))
        .layer(TimeoutLayer::with_status_code(
            StatusCode::REQUEST_TIMEOUT,
            Duration::from_secs(60),
        ))
        .layer(TraceLayer::new_for_http().make_span_with(|request: &axum::http::Request<_>| {
            tracing::info_span!("http_request", method = %request.method(), path = request.uri().path())
        }))
        .layer(cors)
        .with_state(state);

    let listener = TcpListener::bind(config.api_bind).await?;
    axum::serve(listener, app).await?;
    Ok(())
}
