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
use nightly_infrastructure::{ProxmoxReadOnlyClient, db};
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
        routes::cluster_overview,
        routes::cluster_sync,
        routes::projects_list,
        routes::projects_create,
        routes::projects_get,
        routes::quotas_get,
        routes::admin_quotas_update,
        routes::quotas_reserve_test,
        routes::tasks_list,
        routes::tasks_get,
        routes::ai_providers,
        routes::ai_conversations_list,
        routes::ai_chat,
        routes::audit_list,
    ),
    components(schemas(
        HealthResponse,
        ErrorResponse,
        AuthConfigResponse,
        MeResponse,
        DevLoginRequest,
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
        AiProviderStatusDto,
        AiToolCallDto,
        AiChatRequest,
        AiChatResponse,
        AiConversationDto,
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
    let default_tenant_id = db::ensure_bootstrap_state(&pool).await?;
    ApalisPostgresQueue::setup(&pool).await?;

    let proxmox = ProxmoxReadOnlyClient::new(config.proxmox.clone())?;
    let queue = ApalisPostgresQueue::new(&pool);
    let ai = AiOrchestrator::from_config(config.ai.clone());

    tracing::info!(
        bind = %config.api_bind,
        env = %config.app_env,
        dev_login = config.is_dev_login_enabled(),
        oidc_configured = config.entra.is_configured(),
        proxmox_token_configured = config.proxmox.is_token_configured(),
        "Starting Nightly API server (Delivery 1 — Proxmox strictly Read-Only)"
    );

    let state = AppState {
        config: config.clone(),
        pool,
        default_tenant_id,
        proxmox,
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
        .route("/api/v1/cluster/overview", get(routes::cluster_overview))
        .route("/api/v1/cluster/sync", post(routes::cluster_sync))
        .route(
            "/api/v1/projects",
            get(routes::projects_list).post(routes::projects_create),
        )
        .route("/api/v1/projects/{project_id}", get(routes::projects_get))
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
        .layer(TraceLayer::new_for_http())
        .layer(cors)
        .with_state(state);

    let listener = TcpListener::bind(config.api_bind).await?;
    axum::serve(listener, app).await?;
    Ok(())
}
