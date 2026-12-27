use std::convert::Infallible;
use std::time::Duration;

use axum::{
    Json,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{
        IntoResponse, Redirect, Response,
        sse::{Event, KeepAlive, Sse},
    },
};
use axum_extra::extract::cookie::{Cookie, CookieJar, SameSite};
use futures::stream::{self, Stream};
use nightly_api_contract::*;
use nightly_application::AppState;
use nightly_domain::{
    AuthContext, ClusterConnectionStatus, DomainError, Permission, ResourceType, Role,
};
use nightly_infrastructure::db::{
    ai::list_conversations,
    approvals::{
        approve_approval_and_create_task, create_plan_task, get_approval, list_approvals,
        reject_approval,
    },
    audit::{NewAuditEvent, list_audit_events, record_audit_event},
    auth::{
        UpsertUserParams, consume_oidc_state, create_session, delete_session,
        generate_opaque_token, list_tenant_users, resolve_session, set_tenant_user_role,
        set_tenant_user_status, store_oidc_state, upsert_user_and_nite_membership,
    },
    projects::{
        ProjectScope, create_project, get_project, list_projects, list_user_project_access,
    },
    quotas::{
        ReserveQuotaParams, get_tenant_quota_summary, get_user_quota_summary,
        reserve_quota_and_create_task, upsert_tenant_quota_policy, upsert_user_quota_policy,
    },
    resources::{
        ProposeActionParams, ProposeCreateResourceParams, list_resources, propose_create_resource,
        propose_resource_action,
    },
    tasks::{create_task, get_task, list_task_events, list_tasks},
};
use nightly_queue::{PlatformJob, TaskQueue};
use serde::Deserialize;
use uuid::Uuid;

pub const SESSION_COOKIE_NAME: &str = "nightly_session";

pub struct ApiError(pub DomainError);

impl From<DomainError> for ApiError {
    fn from(value: DomainError) -> Self {
        Self(value)
    }
}

impl From<nightly_infrastructure::InfraError> for ApiError {
    fn from(value: nightly_infrastructure::InfraError) -> Self {
        Self(value.into())
    }
}

impl From<nightly_policy::PolicyError> for ApiError {
    fn from(value: nightly_policy::PolicyError) -> Self {
        Self(DomainError::Forbidden(value.to_string()))
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let (status, code) = match &self.0 {
            DomainError::Unauthorized(_) => (StatusCode::UNAUTHORIZED, "unauthorized"),
            DomainError::Forbidden(_) => (StatusCode::FORBIDDEN, "forbidden"),
            DomainError::NotFound(_) => (StatusCode::NOT_FOUND, "not_found"),
            DomainError::Conflict(_) => (StatusCode::CONFLICT, "conflict"),
            DomainError::Validation(_) => (StatusCode::BAD_REQUEST, "validation_error"),
            DomainError::QuotaExceeded { .. } => (StatusCode::CONFLICT, "quota_exceeded"),
            DomainError::Internal(_) => (StatusCode::INTERNAL_SERVER_ERROR, "internal_error"),
        };

        let message = match &self.0 {
            DomainError::Internal(inner) => {
                tracing::error!(error = %inner, "Internal API error");
                "Erro interno no servidor.".to_string()
            }
            other => other.to_string(),
        };

        (
            status,
            Json(ErrorResponse {
                code: code.to_string(),
                message,
            }),
        )
            .into_response()
    }
}

async fn require_auth(state: &AppState, jar: &CookieJar) -> Result<AuthContext, ApiError> {
    let Some(cookie) = jar.get(SESSION_COOKIE_NAME) else {
        return Err(DomainError::Unauthorized("sessão ausente".to_string()).into());
    };
    let auth = resolve_session(
        &state.pool,
        cookie.value(),
        state.config.is_dev_login_enabled(),
    )
    .await?
    .ok_or_else(|| DomainError::Unauthorized("sessão inválida ou expirada".to_string()))?;
    Ok(auth)
}

fn require_csrf(auth: &AuthContext, headers: &HeaderMap) -> Result<(), ApiError> {
    let supplied = headers
        .get("x-csrf-token")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    if supplied != auth.csrf_token {
        return Err(DomainError::Forbidden("token CSRF inválido ou ausente".to_string()).into());
    }
    Ok(())
}

fn build_session_cookie(state: &AppState, raw_token: String) -> Cookie<'static> {
    let mut cookie = Cookie::build((SESSION_COOKIE_NAME, raw_token))
        .path("/")
        .http_only(true)
        .same_site(SameSite::Lax)
        .build();
    if state.config.is_production() {
        cookie.set_secure(true);
    }
    cookie
}

#[utoipa::path(
    get,
    path = "/api/v1/health",
    responses((status = 200, body = HealthResponse))
)]
pub async fn health(State(state): State<AppState>) -> Json<HealthResponse> {
    let db_ok = sqlx::query("SELECT 1").execute(&state.pool).await.is_ok();
    let proxmox = state.proxmox.get_overview().await;
    let proxmox_status = match proxmox.status {
        ClusterConnectionStatus::Connected => "connected",
        ClusterConnectionStatus::Unconfigured => "unconfigured",
        ClusterConnectionStatus::Degraded => "degraded",
    }
    .to_string();

    Json(HealthResponse {
        status: if db_ok { "ok" } else { "degraded" }.to_string(),
        service: "nightly-api".to_string(),
        database_ok: db_ok,
        proxmox_status,
        timestamp: chrono::Utc::now(),
    })
}

#[utoipa::path(
    get,
    path = "/api/v1/auth/config",
    responses((status = 200, body = AuthConfigResponse))
)]
pub async fn auth_config(State(state): State<AppState>) -> Json<AuthConfigResponse> {
    Json(AuthConfigResponse {
        platform_name: "Nightly".to_string(),
        domain: "nightly.nite.tec.br".to_string(),
        oidc_configured: state.config.entra.is_configured(),
        oidc_provider: "Microsoft Entra ID".to_string(),
        dev_login_enabled: state.config.is_dev_login_enabled(),
    })
}

pub async fn oidc_login(State(state): State<AppState>) -> Result<Redirect, ApiError> {
    if !state.config.entra.is_configured() {
        return Err(DomainError::Validation(
            "Microsoft Entra ID ainda não configurado no .env (ENTRA_TENANT_ID / ENTRA_CLIENT_ID)."
                .to_string(),
        )
        .into());
    }

    let state_token = generate_opaque_token();
    let nonce = generate_opaque_token();
    let pkce = crate::oidc::generate_pkce();

    store_oidc_state(&state.pool, &state_token, &nonce, &pkce.verifier, Some("/")).await?;

    let authorize_url = crate::oidc::build_authorize_url(
        &state.config.entra,
        &state_token,
        &nonce,
        &pkce.challenge,
    )
    .map_err(|e| DomainError::Internal(e.to_string()))?;

    Ok(Redirect::temporary(&authorize_url))
}

#[derive(Debug, Deserialize)]
pub struct OidcCallbackQuery {
    pub code: Option<String>,
    pub state: Option<String>,
    pub error: Option<String>,
    pub error_description: Option<String>,
}

pub async fn oidc_callback(
    State(state): State<AppState>,
    Query(query): Query<OidcCallbackQuery>,
    jar: CookieJar,
) -> Result<(CookieJar, Redirect), ApiError> {
    if let Some(err) = query.error {
        let desc = query
            .error_description
            .as_deref()
            .map(nightly_observability::redact_secrets)
            .unwrap_or_default();
        return Err(DomainError::Unauthorized(format!(
            "Entra ID retornou erro OAuth ({err}): {desc}"
        ))
        .into());
    }

    let (Some(code), Some(oauth_state)) = (query.code, query.state) else {
        return Err(DomainError::Unauthorized(
            "callback OIDC sem parâmetros code/state obrigatórios".to_string(),
        )
        .into());
    };

    let saved = consume_oidc_state(&state.pool, &oauth_state).await?;
    let claims = crate::oidc::exchange_code_and_verify(
        &state.config.entra,
        &code,
        &saved.pkce_verifier,
        &saved.nonce,
    )
    .await
    .map_err(|e| DomainError::Unauthorized(format!("falha na autenticação Entra ID: {e}")))?;

    let email = crate::oidc::verified_unijorge_email(&claims, &state.config.entra.tenant_id)
        .map_err(|e| DomainError::Unauthorized(e.to_string()))?;
    let display_name = claims.name.unwrap_or_else(|| email.clone());

    let is_bootstrap_admin = email.eq_ignore_ascii_case(&state.config.bootstrap_admin_email);
    let default_role = if is_bootstrap_admin {
        Role::Admin
    } else {
        Role::User
    };

    let (user_id, _role) = upsert_user_and_nite_membership(
        &state.pool,
        UpsertUserParams {
            issuer: &claims.iss,
            subject: &claims.sub,
            email: &email,
            display_name: &display_name,
            default_tenant_id: state.default_tenant_id,
            desired_role_if_new: default_role,
            force_role: is_bootstrap_admin.then_some(Role::Admin),
        },
    )
    .await?;

    let created = create_session(
        &state.pool,
        user_id,
        state.default_tenant_id,
        state.config.session_ttl_hours,
        None,
        None,
    )
    .await?;

    record_audit_event(
        &state.pool,
        NewAuditEvent {
            tenant_id: Some(state.default_tenant_id),
            project_id: None,
            resource_id: None,
            task_id: None,
            approval_id: None,
            actor_kind: "user",
            actor_id: &user_id.to_string(),
            action: "auth_oidc_login",
            policy_decision: "allowed",
            correlation_id: &created.session_id.to_string(),
            payload: serde_json::json!({ "email": email, "provider": "entra_id" }),
            outcome: "succeeded",
        },
    )
    .await?;

    let cookie = build_session_cookie(&state, created.raw_token);
    let redirect_to = format!(
        "{}{}",
        state.config.frontend_origin.trim_end_matches('/'),
        saved.redirect_after.unwrap_or_else(|| "/".to_string())
    );
    Ok((jar.add(cookie), Redirect::temporary(&redirect_to)))
}

#[utoipa::path(
    post,
    path = "/api/v1/auth/dev-login",
    request_body = DevLoginRequest,
    responses((status = 200, body = MeResponse), (status = 403, body = ErrorResponse))
)]
pub async fn dev_login(
    State(state): State<AppState>,
    jar: CookieJar,
    Json(req): Json<DevLoginRequest>,
) -> Result<(CookieJar, Json<MeResponse>), ApiError> {
    if !state.config.is_dev_login_enabled() {
        return Err(DomainError::Forbidden(
            "dev-login desabilitado fora de development/loopback".to_string(),
        )
        .into());
    }

    let email = req
        .email
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| state.config.bootstrap_admin_email.clone());
    if email.trim().is_empty() {
        return Err(DomainError::Validation("informe um e-mail para o login local".into()).into());
    }
    let display_name = req
        .display_name
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "NITE Local Admin".to_string());
    let role = req
        .role
        .as_deref()
        .map(|value| {
            Role::parse(value)
                .ok_or_else(|| DomainError::Validation("role deve ser admin ou user".into()))
        })
        .transpose()?
        .unwrap_or(Role::Admin);

    let (user_id, assigned_role) = upsert_user_and_nite_membership(
        &state.pool,
        UpsertUserParams {
            issuer: "nightly-dev-local",
            subject: &email.to_ascii_lowercase(),
            email: &email,
            display_name: &display_name,
            default_tenant_id: state.default_tenant_id,
            desired_role_if_new: role,
            force_role: Some(role),
        },
    )
    .await?;

    let created = create_session(
        &state.pool,
        user_id,
        state.default_tenant_id,
        state.config.session_ttl_hours,
        Some("127.0.0.1"),
        Some("dev-login"),
    )
    .await?;

    record_audit_event(
        &state.pool,
        NewAuditEvent {
            tenant_id: Some(state.default_tenant_id),
            project_id: None,
            resource_id: None,
            task_id: None,
            approval_id: None,
            actor_kind: "user",
            actor_id: &user_id.to_string(),
            action: "auth_dev_login",
            policy_decision: "allowed_dev_loopback",
            correlation_id: &created.session_id.to_string(),
            payload: serde_json::json!({ "email": email, "role": assigned_role.as_str() }),
            outcome: "succeeded",
        },
    )
    .await?;

    let cookie = build_session_cookie(&state, created.raw_token);
    Ok((
        jar.add(cookie),
        Json(MeResponse {
            user_id,
            email,
            display_name,
            tenant_id: state.default_tenant_id,
            tenant_slug: "nite".to_string(),
            tenant_name: "NITE".to_string(),
            role: assigned_role.as_str().to_string(),
            csrf_token: created.csrf_token,
        }),
    ))
}

#[utoipa::path(
    post,
    path = "/api/v1/auth/logout",
    responses((status = 204))
)]
pub async fn logout(
    State(state): State<AppState>,
    jar: CookieJar,
) -> Result<(CookieJar, StatusCode), ApiError> {
    if let Some(cookie) = jar.get(SESSION_COOKIE_NAME) {
        let _ = delete_session(&state.pool, cookie.value()).await;
    }
    let removal = Cookie::build((SESSION_COOKIE_NAME, ""))
        .path("/")
        .http_only(true)
        .build();
    Ok((jar.remove(removal), StatusCode::NO_CONTENT))
}

#[utoipa::path(
    get,
    path = "/api/v1/me",
    responses((status = 200, body = MeResponse), (status = 401, body = ErrorResponse))
)]
pub async fn me(
    State(state): State<AppState>,
    jar: CookieJar,
) -> Result<Json<MeResponse>, ApiError> {
    let auth = require_auth(&state, &jar).await?;
    Ok(Json(MeResponse {
        user_id: auth.user_id,
        email: auth.email,
        display_name: auth.display_name,
        tenant_id: auth.tenant_id,
        tenant_slug: auth.tenant_slug,
        tenant_name: auth.tenant_name,
        role: auth.role.as_str().to_string(),
        csrf_token: auth.csrf_token,
    }))
}

fn user_dto(row: nightly_infrastructure::db::auth::TenantUserRow) -> TenantUserDto {
    TenantUserDto {
        id: row.id,
        email: row.email,
        display_name: row.display_name,
        status: row.status,
        role: row.role.as_str().to_string(),
        created_at: row.created_at,
    }
}

#[utoipa::path(get, path = "/api/v1/admin/users", responses((status = 200, body = Vec<TenantUserDto>)))]
pub async fn admin_users_list(
    State(state): State<AppState>,
    jar: CookieJar,
) -> Result<Json<Vec<TenantUserDto>>, ApiError> {
    let auth = require_auth(&state, &jar).await?;
    nightly_policy::authorize(auth.role, Permission::UserManage)?;
    let users = list_tenant_users(&state.pool, auth.tenant_id).await?;
    Ok(Json(users.into_iter().map(user_dto).collect()))
}

#[utoipa::path(get, path = "/api/v1/admin/users/{user_id}/projects", params(("user_id" = Uuid, Path)), responses((status = 200, body = Vec<UserProjectAccessDto>)))]
pub async fn admin_user_projects_list(
    State(state): State<AppState>,
    jar: CookieJar,
    Path(user_id): Path<Uuid>,
) -> Result<Json<Vec<UserProjectAccessDto>>, ApiError> {
    let auth = require_auth(&state, &jar).await?;
    nightly_policy::authorize(auth.role, Permission::UserManage)?;
    let access = list_user_project_access(&state.pool, auth.tenant_id, user_id).await?;
    Ok(Json(
        access
            .into_iter()
            .map(|row| UserProjectAccessDto {
                project_id: row.project_id,
                is_owner: row.is_owner,
                is_member: row.is_member,
            })
            .collect(),
    ))
}

#[utoipa::path(
    put,
    path = "/api/v1/admin/users/{user_id}/role",
    params(("user_id" = Uuid, Path)),
    request_body = UpdateUserRoleRequest,
    responses((status = 200, body = TenantUserDto))
)]
pub async fn admin_user_role_update(
    State(state): State<AppState>,
    jar: CookieJar,
    headers: HeaderMap,
    Path(user_id): Path<Uuid>,
    Json(req): Json<UpdateUserRoleRequest>,
) -> Result<Json<TenantUserDto>, ApiError> {
    let auth = require_auth(&state, &jar).await?;
    require_csrf(&auth, &headers)?;
    nightly_policy::authorize(auth.role, Permission::UserManage)?;
    let role = Role::parse(&req.role)
        .ok_or_else(|| DomainError::Validation("role deve ser admin ou user".into()))?;
    let updated = set_tenant_user_role(
        &state.pool,
        auth.tenant_id,
        user_id,
        role,
        &state.config.bootstrap_admin_email,
        auth.user_id,
    )
    .await?;
    Ok(Json(user_dto(updated)))
}

#[utoipa::path(put, path = "/api/v1/admin/users/{user_id}/status", params(("user_id" = Uuid, Path)), request_body = UpdateUserStatusRequest, responses((status = 200, body = TenantUserDto)))]
pub async fn admin_user_status_update(
    State(state): State<AppState>,
    jar: CookieJar,
    headers: HeaderMap,
    Path(user_id): Path<Uuid>,
    Json(req): Json<UpdateUserStatusRequest>,
) -> Result<Json<TenantUserDto>, ApiError> {
    let auth = require_auth(&state, &jar).await?;
    require_csrf(&auth, &headers)?;
    nightly_policy::authorize(auth.role, Permission::UserManage)?;
    let active = match req.status.as_str() {
        "active" => true,
        "disabled" => false,
        _ => {
            return Err(DomainError::Validation("status deve ser active ou disabled".into()).into());
        }
    };
    let updated = set_tenant_user_status(
        &state.pool,
        auth.tenant_id,
        user_id,
        active,
        &state.config.bootstrap_admin_email,
        auth.user_id,
    )
    .await?;
    Ok(Json(user_dto(updated)))
}

#[utoipa::path(
    get,
    path = "/api/v1/cluster/overview",
    responses((status = 200, body = ClusterOverviewDto))
)]
pub async fn cluster_overview(
    State(state): State<AppState>,
    jar: CookieJar,
) -> Result<Json<ClusterOverviewDto>, ApiError> {
    let auth = require_auth(&state, &jar).await?;
    nightly_policy::authorize(auth.role, Permission::ClusterRead)?;
    let mut overview = state.proxmox.get_overview().await;
    if auth.role != Role::Admin {
        ProjectScope::load(&state.pool, &auth)
            .await?
            .filter_guests(&state.pool, &mut overview.guests)
            .await?;
    }
    Ok(Json(overview.into()))
}

#[utoipa::path(
    post,
    path = "/api/v1/cluster/sync",
    responses((status = 202, body = TaskDto))
)]
pub async fn cluster_sync(
    State(state): State<AppState>,
    jar: CookieJar,
    headers: HeaderMap,
) -> Result<(StatusCode, Json<TaskDto>), ApiError> {
    let auth = require_auth(&state, &jar).await?;
    require_csrf(&auth, &headers)?;
    nightly_policy::authorize(auth.role, Permission::ClusterSync)?;

    let key = format!("cluster-sync-{}", Uuid::new_v4());
    let task = create_task(
        &state.pool,
        auth.tenant_id,
        None,
        Some(auth.user_id),
        "sync_cluster_inventory",
        &key,
        &serde_json::json!({ "read_only": true }),
    )
    .await?;

    state
        .queue
        .enqueue(
            PlatformJob::SyncClusterInventory {
                task_id: task.id,
                tenant_id: auth.tenant_id,
            },
            &key,
        )
        .await
        .map_err(|e| DomainError::Internal(e.to_string()))?;

    record_audit_event(
        &state.pool,
        NewAuditEvent {
            tenant_id: Some(auth.tenant_id),
            project_id: None,
            resource_id: None,
            task_id: Some(task.id),
            approval_id: None,
            actor_kind: "user",
            actor_id: &auth.user_id.to_string(),
            action: "sync_cluster_inventory_requested",
            policy_decision: "allowed",
            correlation_id: &task.id.to_string(),
            payload: serde_json::json!({ "idempotency_key": key }),
            outcome: "queued",
        },
    )
    .await?;

    Ok((StatusCode::ACCEPTED, Json(task.into())))
}

#[utoipa::path(
    get,
    path = "/api/v1/projects",
    responses((status = 200, body = Vec<ProjectDto>))
)]
pub async fn projects_list(
    State(state): State<AppState>,
    jar: CookieJar,
) -> Result<Json<Vec<ProjectDto>>, ApiError> {
    let auth = require_auth(&state, &jar).await?;
    nightly_policy::authorize(auth.role, Permission::ProjectRead)?;
    let mut list = list_projects(&state.pool, auth.tenant_id).await?;
    let scope = ProjectScope::load(&state.pool, &auth).await?;
    list.retain(|r| scope.allows(Some(r.id)));
    Ok(Json(list.into_iter().map(Into::into).collect()))
}

#[utoipa::path(
    post,
    path = "/api/v1/projects",
    request_body = CreateProjectRequest,
    responses((status = 201, body = ProjectDto))
)]
pub async fn projects_create(
    State(state): State<AppState>,
    jar: CookieJar,
    headers: HeaderMap,
    Json(req): Json<CreateProjectRequest>,
) -> Result<(StatusCode, Json<ProjectDto>), ApiError> {
    let auth = require_auth(&state, &jar).await?;
    require_csrf(&auth, &headers)?;
    nightly_policy::authorize(auth.role, Permission::ProjectCreate)?;

    let slug = req.slug.trim().to_ascii_lowercase();
    let name = req.name.trim();
    if slug.is_empty() || name.is_empty() {
        return Err(
            DomainError::Validation("nome e slug do projeto são obrigatórios".to_string()).into(),
        );
    }
    if !slug
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    {
        return Err(DomainError::Validation(
            "slug deve conter apenas letras minúsculas, números e hífen".to_string(),
        )
        .into());
    }

    let project = create_project(
        &state.pool,
        auth.tenant_id,
        &slug,
        name,
        req.description.trim(),
        Some(auth.user_id),
    )
    .await?;

    record_audit_event(
        &state.pool,
        NewAuditEvent {
            tenant_id: Some(auth.tenant_id),
            project_id: Some(project.id),
            resource_id: None,
            task_id: None,
            approval_id: None,
            actor_kind: "user",
            actor_id: &auth.user_id.to_string(),
            action: "project_created",
            policy_decision: "allowed",
            correlation_id: &project.id.to_string(),
            payload: serde_json::json!({ "slug": project.slug, "name": project.name }),
            outcome: "succeeded",
        },
    )
    .await?;

    Ok((StatusCode::CREATED, Json(project.into())))
}

#[utoipa::path(
    get,
    path = "/api/v1/projects/{project_id}",
    params(("project_id" = Uuid, Path, description = "Internal project UUID")),
    responses((status = 200, body = ProjectDto), (status = 404, body = ErrorResponse))
)]
pub async fn projects_get(
    State(state): State<AppState>,
    jar: CookieJar,
    Path(project_id): Path<Uuid>,
) -> Result<Json<ProjectDto>, ApiError> {
    let auth = require_auth(&state, &jar).await?;
    ProjectScope::load(&state.pool, &auth)
        .await?
        .require(Some(project_id))?;
    nightly_policy::authorize(auth.role, Permission::ProjectRead)?;
    let project = get_project(&state.pool, auth.tenant_id, project_id)
        .await?
        .ok_or_else(|| DomainError::NotFound("projeto não encontrado".to_string()))?;
    Ok(Json(project.into()))
}

#[utoipa::path(
    get,
    path = "/api/v1/quotas",
    responses((status = 200, body = QuotaSummaryDto))
)]
pub async fn quotas_get(
    State(state): State<AppState>,
    jar: CookieJar,
) -> Result<Json<QuotaSummaryDto>, ApiError> {
    let auth = require_auth(&state, &jar).await?;
    nightly_policy::authorize(auth.role, Permission::QuotaRead)?;
    let summary = if auth.role == Role::Admin {
        get_tenant_quota_summary(&state.pool, auth.tenant_id).await?
    } else {
        get_user_quota_summary(&state.pool, auth.tenant_id, auth.user_id).await?
    };
    Ok(Json(summary.into()))
}

#[utoipa::path(get, path = "/api/v1/admin/users/{user_id}/quotas", params(("user_id" = Uuid, Path)), responses((status = 200, body = QuotaSummaryDto)))]
pub async fn admin_user_quotas_get(
    State(state): State<AppState>,
    jar: CookieJar,
    Path(user_id): Path<Uuid>,
) -> Result<Json<QuotaSummaryDto>, ApiError> {
    let auth = require_auth(&state, &jar).await?;
    nightly_policy::authorize(auth.role, Permission::UserManage)?;
    if !list_tenant_users(&state.pool, auth.tenant_id)
        .await?
        .iter()
        .any(|user| user.id == user_id)
    {
        return Err(DomainError::NotFound("usuário não encontrado no tenant".into()).into());
    }
    Ok(Json(
        get_user_quota_summary(&state.pool, auth.tenant_id, user_id)
            .await?
            .into(),
    ))
}

#[utoipa::path(put, path = "/api/v1/admin/users/{user_id}/quotas", params(("user_id" = Uuid, Path)), request_body = UpdateQuotaRequest, responses((status = 200, body = QuotaSummaryDto)))]
pub async fn admin_user_quotas_update(
    State(state): State<AppState>,
    jar: CookieJar,
    headers: HeaderMap,
    Path(user_id): Path<Uuid>,
    Json(req): Json<UpdateQuotaRequest>,
) -> Result<Json<QuotaSummaryDto>, ApiError> {
    let auth = require_auth(&state, &jar).await?;
    require_csrf(&auth, &headers)?;
    nightly_policy::authorize(auth.role, Permission::UserManage)?;
    let limits = nightly_domain::QuotaLimits {
        max_cpu_cores: req.max_cpu_cores.max(0),
        max_memory_mib: req.max_memory_mib.max(0),
        max_storage_gib: req.max_storage_gib.max(0),
        max_vms: req.max_vms.max(0),
        max_lxcs: req.max_lxcs.max(0),
        max_applications: Some(20),
        warn_threshold_pct: req.warn_threshold_pct.clamp(1, 100),
        critical_threshold_pct: req.critical_threshold_pct.clamp(1, 100),
    };
    let summary = upsert_user_quota_policy(
        &state.pool,
        auth.tenant_id,
        user_id,
        &limits,
        req.note.trim(),
        auth.user_id,
    )
    .await?;
    Ok(Json(summary.into()))
}

#[utoipa::path(
    put,
    path = "/api/v1/admin/quotas",
    request_body = UpdateQuotaRequest,
    responses((status = 200, body = QuotaSummaryDto))
)]
pub async fn admin_quotas_update(
    State(state): State<AppState>,
    jar: CookieJar,
    headers: HeaderMap,
    Json(req): Json<UpdateQuotaRequest>,
) -> Result<Json<QuotaSummaryDto>, ApiError> {
    let auth = require_auth(&state, &jar).await?;
    require_csrf(&auth, &headers)?;
    nightly_policy::authorize(auth.role, Permission::QuotaWrite)?;

    let limits = nightly_domain::QuotaLimits {
        max_cpu_cores: req.max_cpu_cores.max(0),
        max_memory_mib: req.max_memory_mib.max(0),
        max_storage_gib: req.max_storage_gib.max(0),
        max_vms: req.max_vms.max(0),
        max_lxcs: req.max_lxcs.max(0),
        max_applications: Some(20),
        warn_threshold_pct: req.warn_threshold_pct.clamp(1, 100),
        critical_threshold_pct: req.critical_threshold_pct.clamp(1, 100),
    };

    let updated = upsert_tenant_quota_policy(
        &state.pool,
        auth.tenant_id,
        &limits,
        &req.note,
        auth.user_id,
    )
    .await?;

    record_audit_event(
        &state.pool,
        NewAuditEvent {
            tenant_id: Some(auth.tenant_id),
            project_id: None,
            resource_id: None,
            task_id: None,
            approval_id: None,
            actor_kind: "user",
            actor_id: &auth.user_id.to_string(),
            action: "quota_policy_updated",
            policy_decision: "allowed",
            correlation_id: &auth.tenant_id.to_string(),
            payload: serde_json::json!({
                "max_cpu_cores": limits.max_cpu_cores,
                "max_memory_mib": limits.max_memory_mib,
                "max_storage_gib": limits.max_storage_gib,
                "max_vms": limits.max_vms,
                "max_lxcs": limits.max_lxcs,
            }),
            outcome: "succeeded",
        },
    )
    .await?;

    Ok(Json(updated.into()))
}

#[utoipa::path(
    post,
    path = "/api/v1/projects/{project_id}/quotas/reserve-test",
    params(("project_id" = Uuid, Path)),
    request_body = ReserveQuotaTestRequest,
    responses((status = 202, body = ReserveQuotaTestResponse), (status = 409, body = ErrorResponse))
)]
pub async fn quotas_reserve_test(
    State(state): State<AppState>,
    jar: CookieJar,
    headers: HeaderMap,
    Path(project_id): Path<Uuid>,
    Json(req): Json<ReserveQuotaTestRequest>,
) -> Result<(StatusCode, Json<ReserveQuotaTestResponse>), ApiError> {
    let auth = require_auth(&state, &jar).await?;
    require_csrf(&auth, &headers)?;
    ProjectScope::load(&state.pool, &auth)
        .await?
        .require(Some(project_id))?;
    nightly_policy::authorize(auth.role, Permission::QuotaReserve)?;

    let rtype = match req.resource_type.as_str() {
        "vm" => ResourceType::Vm,
        _ => ResourceType::Lxc,
    };
    let key = req
        .idempotency_key
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| format!("quota-test-{}", Uuid::new_v4()));

    let reserved = reserve_quota_and_create_task(
        &state.pool,
        ReserveQuotaParams {
            tenant_id: auth.tenant_id,
            project_id,
            user_id: Some(auth.user_id),
            resource_type: rtype,
            cpu_cores: req.cpu_cores,
            memory_mib: req.memory_mib,
            storage_gib: req.storage_gib,
            idempotency_key: key.clone(),
            ttl_minutes: 5,
        },
    )
    .await?;

    state
        .queue
        .enqueue(
            PlatformJob::ValidateQuotaReservation {
                task_id: reserved.task.id,
                tenant_id: auth.tenant_id,
                project_id,
                reservation_id: reserved.reservation_id,
                dry_run: true,
            },
            &key,
        )
        .await
        .map_err(|e| DomainError::Internal(e.to_string()))?;

    record_audit_event(
        &state.pool,
        NewAuditEvent {
            tenant_id: Some(auth.tenant_id),
            project_id: Some(project_id),
            resource_id: None,
            task_id: Some(reserved.task.id),
            approval_id: None,
            actor_kind: "user",
            actor_id: &auth.user_id.to_string(),
            action: "quota_reservation_dry_run",
            policy_decision: "allowed",
            correlation_id: &reserved.task.id.to_string(),
            payload: serde_json::json!({
                "reservation_id": reserved.reservation_id,
                "resource_type": rtype.as_str(),
                "cpu_cores": req.cpu_cores,
                "memory_mib": req.memory_mib,
                "storage_gib": req.storage_gib,
            }),
            outcome: "queued",
        },
    )
    .await?;

    Ok((
        StatusCode::ACCEPTED,
        Json(ReserveQuotaTestResponse {
            reservation_id: reserved.reservation_id,
            task: reserved.task.into(),
        }),
    ))
}

#[utoipa::path(
    get,
    path = "/api/v1/tasks",
    responses((status = 200, body = Vec<TaskDto>))
)]
pub async fn tasks_list(
    State(state): State<AppState>,
    jar: CookieJar,
) -> Result<Json<Vec<TaskDto>>, ApiError> {
    let auth = require_auth(&state, &jar).await?;
    nightly_policy::authorize(auth.role, Permission::TaskRead)?;
    let scope = ProjectScope::load(&state.pool, &auth).await?;
    let list = list_tasks(&state.pool, auth.tenant_id, scope.project_ids(), 50).await?;
    Ok(Json(list.into_iter().map(Into::into).collect()))
}

#[utoipa::path(
    get,
    path = "/api/v1/tasks/{task_id}",
    params(("task_id" = Uuid, Path)),
    responses((status = 200, body = TaskDto), (status = 404, body = ErrorResponse))
)]
pub async fn tasks_get(
    State(state): State<AppState>,
    jar: CookieJar,
    Path(task_id): Path<Uuid>,
) -> Result<Json<TaskDto>, ApiError> {
    let auth = require_auth(&state, &jar).await?;
    nightly_policy::authorize(auth.role, Permission::TaskRead)?;
    let task = get_task(&state.pool, auth.tenant_id, task_id)
        .await?
        .ok_or_else(|| DomainError::NotFound("tarefa não encontrada".to_string()))?;
    ProjectScope::load(&state.pool, &auth)
        .await?
        .require(task.project_id)?;
    Ok(Json(task.into()))
}

pub async fn tasks_events_sse(
    State(state): State<AppState>,
    jar: CookieJar,
    Path(task_id): Path<Uuid>,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, ApiError> {
    let auth = require_auth(&state, &jar).await?;
    nightly_policy::authorize(auth.role, Permission::TaskRead)?;

    let exists = get_task(&state.pool, auth.tenant_id, task_id).await?;
    if exists.is_none() {
        return Err(DomainError::NotFound("tarefa não encontrada".to_string()).into());
    }

    let project_id = exists.and_then(|t| t.project_id);
    ProjectScope::load(&state.pool, &auth)
        .await?
        .require(project_id)?;
    let pool = state.pool.clone();
    let tenant_id = auth.tenant_id;

    let stream = stream::unfold((0i64, false, 0u32), move |(last_id, done, ticks)| {
        let pool = pool.clone();
        let auth = auth.clone();
        async move {
            if done || ticks > 120 {
                return None;
            }
            if ticks > 0 {
                tokio::time::sleep(Duration::from_millis(600)).await;
            }

            if !ProjectScope::load(&pool, &auth)
                .await
                .ok()?
                .allows(project_id)
            {
                return None;
            }
            let events = list_task_events(&pool, tenant_id, task_id, last_id)
                .await
                .unwrap_or_default();
            let mut next_last = last_id;
            let mut terminal = false;
            let mut payload = Vec::new();
            for ev in events {
                next_last = ev.id;
                if matches!(ev.status.as_str(), "succeeded" | "failed" | "cancelled") {
                    terminal = true;
                }
                payload.push(TaskEventDto::from(ev));
            }

            let json = serde_json::to_string(&payload).unwrap_or_else(|_| "[]".to_string());
            let event = Event::default().event("task_events").data(json);
            Some((Ok(event), (next_last, terminal, ticks + 1)))
        }
    });

    Ok(Sse::new(stream).keep_alive(KeepAlive::default()))
}

#[utoipa::path(
    get,
    path = "/api/v1/ai/providers",
    responses((status = 200, body = Vec<AiProviderStatusDto>))
)]
pub async fn ai_providers(
    State(state): State<AppState>,
    jar: CookieJar,
) -> Result<Json<Vec<AiProviderStatusDto>>, ApiError> {
    let auth = require_auth(&state, &jar).await?;
    nightly_policy::authorize(auth.role, Permission::AiChat)?;
    let list = state
        .ai
        .provider_statuses()
        .into_iter()
        .map(|p| AiProviderStatusDto {
            id: p.id,
            label: p.label,
            model: p.model,
            local: p.local,
            configured: p.configured,
        })
        .collect();
    Ok(Json(list))
}

#[utoipa::path(
    get,
    path = "/api/v1/ai/conversations",
    responses((status = 200, body = Vec<AiConversationDto>))
)]
pub async fn ai_conversations_list(
    State(state): State<AppState>,
    jar: CookieJar,
) -> Result<Json<Vec<AiConversationDto>>, ApiError> {
    let auth = require_auth(&state, &jar).await?;
    nightly_policy::authorize(auth.role, Permission::AiChat)?;
    let list = list_conversations(&state.pool, auth.tenant_id, auth.user_id)
        .await?
        .into_iter()
        .map(|c| AiConversationDto {
            id: c.id,
            title: c.title,
            provider: c.provider,
            updated_at: c.updated_at,
        })
        .collect();
    Ok(Json(list))
}

#[utoipa::path(
    post,
    path = "/api/v1/ai/chat",
    request_body = AiChatRequest,
    responses((status = 200, body = AiChatResponse))
)]
pub async fn ai_chat(
    State(state): State<AppState>,
    jar: CookieJar,
    headers: HeaderMap,
    Json(req): Json<AiChatRequest>,
) -> Result<Json<AiChatResponse>, ApiError> {
    let auth = require_auth(&state, &jar).await?;
    require_csrf(&auth, &headers)?;

    let trimmed = req.message.trim();
    if trimmed.is_empty() {
        return Err(DomainError::Validation("mensagem não pode ser vazia".to_string()).into());
    }

    let output = state
        .ai
        .chat(
            &state.pool,
            &state.proxmox,
            &auth,
            nightly_ai::ChatRequestParams {
                conversation_id: req.conversation_id,
                project_id: req.project_id,
                preferred_provider: req.provider.as_deref(),
                user_message: trimmed,
            },
        )
        .await
        .map_err(|e| match e {
            nightly_ai::AiError::Forbidden(m) => DomainError::Forbidden(m),
            nightly_ai::AiError::Infra(err) => err.into(),
            other => DomainError::Internal(other.to_string()),
        })?;

    Ok(Json(AiChatResponse {
        conversation_id: output.conversation_id,
        provider_used: output.provider_used,
        model_used: output.model_used,
        assistant_message: output.assistant_message,
        tool_calls: output
            .tool_calls
            .into_iter()
            .map(|tc| AiToolCallDto {
                tool_name: tc.tool_name,
                normalized_args: tc.normalized_args,
                risk_level: tc.risk_level,
                policy_decision: tc.policy_decision,
                result_summary: tc.result_summary,
            })
            .collect(),
    }))
}

#[utoipa::path(
    get,
    path = "/api/v1/audit",
    responses((status = 200, body = Vec<AuditEventDto>))
)]
pub async fn audit_list(
    State(state): State<AppState>,
    jar: CookieJar,
) -> Result<Json<Vec<AuditEventDto>>, ApiError> {
    let auth = require_auth(&state, &jar).await?;
    nightly_policy::authorize(auth.role, Permission::AuditRead)?;
    let scope = ProjectScope::load(&state.pool, &auth).await?;
    let events = list_audit_events(&state.pool, auth.tenant_id, scope.project_ids(), 100).await?;
    Ok(Json(events.into_iter().map(Into::into).collect()))
}

pub async fn metrics_endpoint(
    headers: HeaderMap,
    handle: Option<nightly_observability::PrometheusHandle>,
) -> Response {
    let _ = headers;
    match handle {
        Some(h) => (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "text/plain; version=0.0.4")],
            h.render(),
        )
            .into_response(),
        None => (StatusCode::SERVICE_UNAVAILABLE, "metrics disabled").into_response(),
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/cluster/catalog",
    responses((status = 200, body = ClusterCatalogDto))
)]
pub async fn cluster_catalog(
    State(state): State<AppState>,
    jar: CookieJar,
) -> Result<Json<ClusterCatalogDto>, ApiError> {
    let auth = require_auth(&state, &jar).await?;
    nightly_policy::authorize(auth.role, Permission::ResourceCreate)?;
    let catalog = state.proxmox.get_catalog().await;
    Ok(Json(catalog.into()))
}

#[utoipa::path(
    get,
    path = "/api/v1/provisioning/status",
    responses((status = 200, body = ProvisioningStatusDto))
)]
pub async fn provisioning_status(
    State(state): State<AppState>,
    jar: CookieJar,
) -> Result<Json<ProvisioningStatusDto>, ApiError> {
    let auth = require_auth(&state, &jar).await?;
    nightly_policy::authorize(auth.role, Permission::ClusterRead)?;
    Ok(Json(ProvisioningStatusDto {
        provision_token_configured: state.proxmox_provision.is_configured(),
        provision_token_id: state.proxmox_provision.config().token_id.clone(),
        tofu_available: state.tofu.is_bin_available(),
        state_backend: state.tofu.config().state_backend.clone(),
        pg_schema: state.tofu.config().pg_schema_name.clone(),
    }))
}

#[utoipa::path(
    get,
    path = "/api/v1/resources",
    responses((status = 200, body = Vec<ManagedResourceDto>))
)]
pub async fn resources_list(
    State(state): State<AppState>,
    jar: CookieJar,
) -> Result<Json<Vec<ManagedResourceDto>>, ApiError> {
    let auth = require_auth(&state, &jar).await?;
    nightly_policy::authorize(auth.role, Permission::ProjectRead)?;
    let overview = state.proxmox.get_overview().await;
    let _ = nightly_infrastructure::db::resources::reconcile_resources_with_cluster(
        &state.pool,
        &state.proxmox,
        &overview,
        auth.tenant_id,
    )
    .await;
    let mut list = list_resources(&state.pool, auth.tenant_id, None).await?;
    let scope = ProjectScope::load(&state.pool, &auth).await?;
    list.retain(|r| scope.allows(Some(r.project_id)));
    Ok(Json(list.into_iter().map(Into::into).collect()))
}

#[utoipa::path(get, path = "/api/v1/resources/live", responses((status = 200, body = Vec<ProxmoxGuestDto>)))]
pub async fn resources_live(
    State(state): State<AppState>,
    jar: CookieJar,
) -> Result<Json<Vec<ProxmoxGuestDto>>, ApiError> {
    let auth = require_auth(&state, &jar).await?;
    nightly_policy::authorize(auth.role, Permission::ProjectRead)?;
    let mut overview = state.proxmox.get_overview().await;
    ProjectScope::load(&state.pool, &auth)
        .await?
        .filter_guests(&state.pool, &mut overview.guests)
        .await?;
    Ok(Json(overview.guests.into_iter().map(Into::into).collect()))
}

#[utoipa::path(
    get,
    path = "/api/v1/projects/{project_id}/resources",
    params(("project_id" = Uuid, Path)),
    responses((status = 200, body = Vec<ManagedResourceDto>))
)]
pub async fn project_resources_list(
    State(state): State<AppState>,
    jar: CookieJar,
    Path(project_id): Path<Uuid>,
) -> Result<Json<Vec<ManagedResourceDto>>, ApiError> {
    let auth = require_auth(&state, &jar).await?;
    ProjectScope::load(&state.pool, &auth)
        .await?
        .require(Some(project_id))?;
    nightly_policy::authorize(auth.role, Permission::ProjectRead)?;
    let overview = state.proxmox.get_overview().await;
    let _ = nightly_infrastructure::db::resources::reconcile_resources_with_cluster(
        &state.pool,
        &state.proxmox,
        &overview,
        auth.tenant_id,
    )
    .await;
    let list = list_resources(&state.pool, auth.tenant_id, Some(project_id)).await?;
    Ok(Json(list.into_iter().map(Into::into).collect()))
}

#[utoipa::path(
    post,
    path = "/api/v1/projects/{project_id}/resources",
    params(("project_id" = Uuid, Path)),
    request_body = CreateResourceRequest,
    responses((status = 202, body = ProposeResourceResponse), (status = 409, body = ErrorResponse))
)]
pub async fn project_resources_propose(
    State(state): State<AppState>,
    jar: CookieJar,
    headers: HeaderMap,
    Path(project_id): Path<Uuid>,
    Json(req): Json<CreateResourceRequest>,
) -> Result<(StatusCode, Json<ProposeResourceResponse>), ApiError> {
    let auth = require_auth(&state, &jar).await?;
    require_csrf(&auth, &headers)?;
    ProjectScope::load(&state.pool, &auth)
        .await?
        .require(Some(project_id))?;
    nightly_policy::authorize(auth.role, Permission::ResourceCreate)?;

    let rtype = match req.resource_type.as_str() {
        "vm" => ResourceType::Vm,
        "lxc" => ResourceType::Lxc,
        other => {
            return Err(DomainError::Validation(format!(
                "resource_type inválido: {other} (use 'lxc' ou 'vm')"
            ))
            .into());
        }
    };

    let ov = state.proxmox.get_overview().await;
    let existing_vmids: Vec<i64> = ov.guests.iter().map(|g| g.vmid).collect();
    if rtype == nightly_domain::ResourceType::Vm {
        let catalog = state.proxmox.get_catalog().await;
        nightly_domain::validate_vm_template_selection(
            &catalog,
            &req.node,
            &req.template,
            req.storage_gib,
        )?;
    }
    let inferred_os = req.os_type.unwrap_or_else(|| {
        let lower = req.template.to_ascii_lowercase();
        if lower.contains("alpine") {
            "alpine".to_string()
        } else if lower.contains("ubuntu") {
            "ubuntu".to_string()
        } else {
            "debian".to_string()
        }
    });

    let outcome = propose_create_resource(
        &state.pool,
        ProposeCreateResourceParams {
            tenant_id: auth.tenant_id,
            project_id,
            requested_by_user_id: Some(auth.user_id),
            requested_by_actor: format!("user:{}", auth.email),
            app_env: state.config.app_env.clone(),
            resource_type: rtype,
            hostname: req.hostname,
            node: req.node,
            template: req.template,
            os_type: inferred_os,
            storage_pool: req.storage_pool.unwrap_or_else(|| "local-zfs".to_string()),
            bridge: req.bridge.unwrap_or_else(|| "vmbr0".to_string()),
            ipv4_cidr: req.ipv4_cidr,
            ssh_public_key: req.ssh_public_key,
            ssh_username: req.ssh_username,
            cpu_cores: req.cpu_cores,
            memory_mib: req.memory_mib,
            storage_gib: req.storage_gib,
            existing_cluster_vmids: existing_vmids,
        },
    )
    .await?;

    record_audit_event(
        &state.pool,
        NewAuditEvent {
            tenant_id: Some(auth.tenant_id),
            project_id: Some(project_id),
            resource_id: Some(outcome.resource.id),
            task_id: None,
            approval_id: Some(outcome.approval.id),
            actor_kind: "user",
            actor_id: &auth.user_id.to_string(),
            action: &outcome.approval.action_name,
            policy_decision: "pending_human_approval",
            correlation_id: &outcome.approval.id.to_string(),
            payload: outcome.approval.normalized_params.clone(),
            outcome: "pending",
        },
    )
    .await?;

    Ok((
        StatusCode::ACCEPTED,
        Json(ProposeResourceResponse {
            resource: outcome.resource.into(),
            approval: outcome.approval.into(),
        }),
    ))
}

#[utoipa::path(
    post,
    path = "/api/v1/resources/{resource_id}/actions",
    params(("resource_id" = Uuid, Path)),
    request_body = ResourceActionRequest,
    responses((status = 202, body = ApprovalDto))
)]
pub async fn resource_action_propose(
    State(state): State<AppState>,
    jar: CookieJar,
    headers: HeaderMap,
    Path(resource_id): Path<Uuid>,
    Json(req): Json<ResourceActionRequest>,
) -> Result<(StatusCode, Json<ApprovalDto>), ApiError> {
    let auth = require_auth(&state, &jar).await?;
    require_csrf(&auth, &headers)?;

    let perm = if matches!(req.action.as_str(), "delete" | "delete_resource") {
        Permission::ResourceDestroy
    } else {
        Permission::ResourceOperate
    };
    nightly_policy::authorize(auth.role, perm)?;

    ProjectScope::load(&state.pool, &auth)
        .await?
        .require_resource(&state.pool, resource_id)
        .await?;
    let approval = propose_resource_action(
        &state.pool,
        ProposeActionParams {
            tenant_id: auth.tenant_id,
            resource_id,
            requested_by_user_id: Some(auth.user_id),
            requested_by_actor: format!("user:{}", auth.email),
            action: req.action,
            new_cpu_cores: req.cpu_cores,
            new_memory_mib: req.memory_mib,
            new_storage_gib: req.storage_gib,
        },
    )
    .await?;

    record_audit_event(
        &state.pool,
        NewAuditEvent {
            tenant_id: Some(auth.tenant_id),
            project_id: approval.project_id,
            resource_id: approval.resource_id,
            task_id: None,
            approval_id: Some(approval.id),
            actor_kind: "user",
            actor_id: &auth.user_id.to_string(),
            action: &approval.action_name,
            policy_decision: "pending_human_approval",
            correlation_id: &approval.id.to_string(),
            payload: approval.normalized_params.clone(),
            outcome: "pending",
        },
    )
    .await?;

    Ok((StatusCode::ACCEPTED, Json(approval.into())))
}

#[utoipa::path(
    get,
    path = "/api/v1/approvals",
    responses((status = 200, body = Vec<ApprovalDto>))
)]
pub async fn approvals_list(
    State(state): State<AppState>,
    jar: CookieJar,
) -> Result<Json<Vec<ApprovalDto>>, ApiError> {
    let auth = require_auth(&state, &jar).await?;
    nightly_policy::authorize(auth.role, Permission::ApprovalRead)?;
    let scope = ProjectScope::load(&state.pool, &auth).await?;
    let list = list_approvals(&state.pool, auth.tenant_id, scope.project_ids(), None).await?;
    Ok(Json(list.into_iter().map(Into::into).collect()))
}

#[utoipa::path(
    post,
    path = "/api/v1/approvals/{approval_id}/plan",
    params(("approval_id" = Uuid, Path)),
    responses((status = 202, body = TaskDto))
)]
pub async fn approvals_plan(
    State(state): State<AppState>,
    jar: CookieJar,
    headers: HeaderMap,
    Path(approval_id): Path<Uuid>,
) -> Result<(StatusCode, Json<TaskDto>), ApiError> {
    let auth = require_auth(&state, &jar).await?;
    require_csrf(&auth, &headers)?;
    ProjectScope::load(&state.pool, &auth)
        .await?
        .require_approval(&state.pool, approval_id)
        .await?;
    nightly_policy::authorize(auth.role, Permission::ApprovalDecide)?;

    let task = create_plan_task(&state.pool, auth.tenant_id, approval_id, auth.user_id).await?;
    state
        .queue
        .enqueue(
            PlatformJob::GenerateApprovalPlan {
                task_id: task.id,
                tenant_id: auth.tenant_id,
                approval_id,
            },
            &task.idempotency_key,
        )
        .await
        .map_err(|e| DomainError::Internal(e.to_string()))?;

    Ok((StatusCode::ACCEPTED, Json(task.into())))
}

#[utoipa::path(
    post,
    path = "/api/v1/approvals/{approval_id}/approve",
    params(("approval_id" = Uuid, Path)),
    request_body = ApprovalDecisionRequest,
    responses((status = 202, body = ApproveExecutionResponse))
)]
pub async fn approvals_approve(
    State(state): State<AppState>,
    jar: CookieJar,
    headers: HeaderMap,
    Path(approval_id): Path<Uuid>,
    Json(req): Json<ApprovalDecisionRequest>,
) -> Result<(StatusCode, Json<ApproveExecutionResponse>), ApiError> {
    let auth = require_auth(&state, &jar).await?;
    require_csrf(&auth, &headers)?;
    ProjectScope::load(&state.pool, &auth)
        .await?
        .require_approval(&state.pool, approval_id)
        .await?;
    nightly_policy::authorize(auth.role, Permission::ApprovalDecide)?;

    let existing = get_approval(&state.pool, auth.tenant_id, approval_id)
        .await?
        .ok_or_else(|| DomainError::NotFound("aprovação não encontrada".to_string()))?;
    if existing.action_name == "delete_resource" {
        nightly_policy::authorize(auth.role, Permission::ResourceDestroy)?;
    }

    let note = if req.note.trim().is_empty() {
        None
    } else {
        Some(req.note.trim())
    };
    let (approval, task) = approve_approval_and_create_task(
        &state.pool,
        auth.tenant_id,
        approval_id,
        auth.user_id,
        note,
        req.plan_task_id,
    )
    .await?;

    if let Err(err) = state
        .queue
        .enqueue(
            PlatformJob::ExecuteApprovedAction {
                task_id: task.id,
                tenant_id: auth.tenant_id,
                approval_id,
            },
            &task.idempotency_key,
        )
        .await
    {
        tracing::warn!(%err, task_id=%task.id, "Approved task awaits queue recovery");
    }

    record_audit_event(
        &state.pool,
        NewAuditEvent {
            tenant_id: Some(auth.tenant_id),
            project_id: approval.project_id,
            resource_id: approval.resource_id,
            task_id: Some(task.id),
            approval_id: Some(approval.id),
            actor_kind: "user",
            actor_id: &auth.user_id.to_string(),
            action: "approval_approved",
            policy_decision: "approved_by_human",
            correlation_id: &approval.id.to_string(),
            payload: serde_json::json!({ "action_name": approval.action_name, "note": note, "plan_task_id": approval.plan_task_id }),
            outcome: "queued",
        },
    )
    .await?;

    Ok((
        StatusCode::ACCEPTED,
        Json(ApproveExecutionResponse {
            approval: approval.into(),
            task: task.into(),
        }),
    ))
}

#[utoipa::path(
    post,
    path = "/api/v1/approvals/{approval_id}/reject",
    params(("approval_id" = Uuid, Path)),
    request_body = ApprovalDecisionRequest,
    responses((status = 200, body = ApprovalDto))
)]
pub async fn approvals_reject(
    State(state): State<AppState>,
    jar: CookieJar,
    headers: HeaderMap,
    Path(approval_id): Path<Uuid>,
    Json(req): Json<ApprovalDecisionRequest>,
) -> Result<Json<ApprovalDto>, ApiError> {
    let auth = require_auth(&state, &jar).await?;
    require_csrf(&auth, &headers)?;
    ProjectScope::load(&state.pool, &auth)
        .await?
        .require_approval(&state.pool, approval_id)
        .await?;
    nightly_policy::authorize(auth.role, Permission::ApprovalDecide)?;

    let note = if req.note.trim().is_empty() {
        None
    } else {
        Some(req.note.trim())
    };
    let approval =
        reject_approval(&state.pool, auth.tenant_id, approval_id, auth.user_id, note).await?;

    record_audit_event(
        &state.pool,
        NewAuditEvent {
            tenant_id: Some(auth.tenant_id),
            project_id: approval.project_id,
            resource_id: approval.resource_id,
            task_id: None,
            approval_id: Some(approval.id),
            actor_kind: "user",
            actor_id: &auth.user_id.to_string(),
            action: "approval_rejected",
            policy_decision: "rejected_by_human",
            correlation_id: &approval.id.to_string(),
            payload: serde_json::json!({ "action_name": approval.action_name, "note": note }),
            outcome: "rejected",
        },
    )
    .await?;

    Ok(Json(approval.into()))
}

#[utoipa::path(put, path="/api/v1/projects/{project_id}/members/{user_id}", params(("project_id"=Uuid,Path),("user_id"=Uuid,Path)), responses((status=204)))]
pub async fn project_member_add(
    State(state): State<AppState>,
    jar: CookieJar,
    headers: HeaderMap,
    Path((project, user)): Path<(Uuid, Uuid)>,
) -> Result<StatusCode, ApiError> {
    let auth = require_auth(&state, &jar).await?;
    require_csrf(&auth, &headers)?;
    nightly_infrastructure::db::projects::set_project_membership(
        &state.pool,
        &auth,
        project,
        user,
        true,
    )
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(delete, path="/api/v1/projects/{project_id}/members/{user_id}", params(("project_id"=Uuid,Path),("user_id"=Uuid,Path)), responses((status=204)))]
pub async fn project_member_remove(
    State(state): State<AppState>,
    jar: CookieJar,
    headers: HeaderMap,
    Path((project, user)): Path<(Uuid, Uuid)>,
) -> Result<StatusCode, ApiError> {
    let auth = require_auth(&state, &jar).await?;
    require_csrf(&auth, &headers)?;
    nightly_infrastructure::db::projects::set_project_membership(
        &state.pool,
        &auth,
        project,
        user,
        false,
    )
    .await?;
    Ok(StatusCode::NO_CONTENT)
}
