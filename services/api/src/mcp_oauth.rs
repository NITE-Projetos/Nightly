use crate::routes::{ApiError, require_auth, require_csrf};
use axum::{
    Form, Json,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{Html, IntoResponse, Redirect, Response},
};
use axum_extra::extract::cookie::{Cookie, CookieJar, SameSite};
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use nightly_application::{AppState, McpOAuthConfig};
use nightly_domain::Role;
use nightly_infrastructure::db::{
    auth::{
        UpsertUserParams, generate_opaque_token, hash_session_token,
        upsert_user_and_nite_membership,
    },
    mcp_oauth::{self, AuthorizationRequest, Flow},
};
use secrecy::ExposeSecret;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use url::Url;
use uuid::Uuid;

const SCOPE: &str = "mcp:read";
const OFFLINE_SCOPE: &str = "mcp:read offline_access";
const OAUTH_PATH: &str = "/api/v1/mcp/oauth/";
const RESOURCE_METADATA: &str = "/.well-known/oauth-protected-resource/mcp";
const LOGIN_TTL: i64 = 600;
const CONSENT_TTL: i64 = 300;

pub fn challenge(state: &AppState) -> String {
    match &state.config.mcp_oauth {
        Some(cfg) => format!(
            "Bearer realm=\"Nightly MCP\", resource_metadata=\"{}{}\", scope=\"{}\"",
            cfg.issuer, RESOURCE_METADATA, OFFLINE_SCOPE
        ),
        None => "Bearer realm=\"Nightly MCP\"".into(),
    }
}
fn cfg(state: &AppState) -> Result<&McpOAuthConfig, Response> {
    state
        .config
        .mcp_oauth
        .as_ref()
        .filter(|_| state.config.mcp_enabled)
        .ok_or_else(|| StatusCode::NOT_FOUND.into_response())
}
fn secure(mut response: Response) -> Response {
    let h = response.headers_mut();
    h.insert(header::CACHE_CONTROL, "no-store".parse().unwrap());
    h.insert(header::PRAGMA, "no-cache".parse().unwrap());
    h.insert(header::REFERRER_POLICY, "no-referrer".parse().unwrap());
    h.insert(header::X_CONTENT_TYPE_OPTIONS, "nosniff".parse().unwrap());
    h.insert(header::CONTENT_SECURITY_POLICY,"default-src 'none'; form-action 'self'; frame-ancestors 'none'; base-uri 'none'; style-src 'unsafe-inline'".parse().unwrap());
    response
}
fn consent_page(html: String) -> Response {
    let mut response = secure(Html(html).into_response());
    // A native HTML form POST under no-referrer sends Origin: null in browsers.
    // Send only the origin (not the callback URL with its code/state) so the
    // consent endpoint can retain its same-origin CSRF check.
    response
        .headers_mut()
        .insert(header::REFERRER_POLICY, "strict-origin".parse().unwrap());
    response
}
fn reply(value: Value) -> Response {
    secure(Json(value).into_response())
}
fn failure(status: StatusCode, code: &str) -> Response {
    secure((status, Json(json!({"error":code}))).into_response())
}
fn bad(code: &str) -> Response {
    failure(StatusCode::BAD_REQUEST, code)
}
fn internal() -> Response {
    failure(StatusCode::SERVICE_UNAVAILABLE, "temporarily_unavailable")
}
fn invalid_client() -> Response {
    let mut r = failure(StatusCode::UNAUTHORIZED, "invalid_client");
    r.headers_mut().insert(
        header::WWW_AUTHENTICATE,
        "Basic realm=\"Nightly OAuth\"".parse().unwrap(),
    );
    r
}
pub async fn protected_resource(State(state): State<AppState>) -> Response {
    let config = match cfg(&state) {
        Ok(c) => c,
        Err(r) => return r,
    };
    reply(
        json!({"resource":config.resource(),"authorization_servers":[config.issuer],"scopes_supported":[SCOPE,"offline_access"],"bearer_methods_supported":["header"],"resource_name":"Nightly MCP"}),
    )
}
pub async fn metadata(State(state): State<AppState>) -> Response {
    let c = match cfg(&state) {
        Ok(c) => c,
        Err(r) => return r,
    };
    reply(
        json!({"issuer":c.issuer,"authorization_endpoint":format!("{}{}authorize",c.issuer,OAUTH_PATH),
        "token_endpoint":format!("{}{}token",c.issuer,OAUTH_PATH),
        "revocation_endpoint":format!("{}{}revoke",c.issuer,OAUTH_PATH),
        "response_types_supported":["code"],"grant_types_supported":["authorization_code","refresh_token"],
        "token_endpoint_auth_methods_supported":["client_secret_basic","client_secret_post"],
        "revocation_endpoint_auth_methods_supported":["client_secret_basic","client_secret_post"],
        "code_challenge_methods_supported":["S256"],"scopes_supported":[SCOPE,"offline_access"],
        "authorization_response_iss_parameter_supported":true}),
    )
}
#[derive(Deserialize)]
pub struct Authorize {
    client_id: String,
    redirect_uri: String,
    response_type: String,
    state: String,
    code_challenge: String,
    code_challenge_method: String,
    resource: String,
    scope: Option<String>,
}
fn valid_challenge(s: &str) -> bool {
    s.len() == 43 && URL_SAFE_NO_PAD.decode(s).is_ok_and(|x| x.len() == 32)
}
fn valid_verifier(s: &str) -> bool {
    (43..=128).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._~".contains(&b))
}
fn scope(input: Option<&str>) -> Option<String> {
    let Some(value) = input else {
        return Some(OFFLINE_SCOPE.into());
    };
    let parts: Vec<_> = value.split_ascii_whitespace().collect();
    if !parts.contains(&SCOPE) || parts.iter().any(|p| *p != SCOPE && *p != "offline_access") {
        return None;
    }
    Some(
        if parts.contains(&"offline_access") {
            OFFLINE_SCOPE
        } else {
            SCOPE
        }
        .into(),
    )
}
fn valid_target(c: &McpOAuthConfig, r: &AuthorizationRequest) -> bool {
    r.client_id == c.client_id && r.redirect_uri == c.redirect_uri && r.resource == c.resource()
}
fn redirect(c: &McpOAuthConfig, r: &AuthorizationRequest, key: &str, value: &str) -> Response {
    if !valid_target(c, r) {
        return bad("invalid_request");
    }
    // Redirect only to the pre-registered EXACT URI; never reuse untrusted host headers.
    let mut url = match Url::parse(&c.redirect_uri) {
        Ok(u) => u,
        Err(_) => return internal(),
    };
    url.query_pairs_mut()
        .append_pair(key, value)
        .append_pair("state", &r.state)
        .append_pair("iss", &c.issuer);
    secure(Redirect::to(url.as_str()).into_response())
}
// Each authorization attempt gets its own cookie. A second ChatGPT OAuth
// window must not overwrite the browser binding of an earlier consent page.
fn flow_cookie_name(login_state: &str) -> String {
    format!("nightly_mcp_login_{}", hash_session_token(login_state))
}
fn bound_cookie(jar: &CookieJar, login_state: &str) -> Option<String> {
    jar.get(&flow_cookie_name(login_state))
        .map(|c| c.value().to_owned())
        .filter(|s| valid_challenge(s))
}
fn flow_cookie(login_state: &str, value: String) -> Cookie<'static> {
    Cookie::build((flow_cookie_name(login_state), value))
        .path(OAUTH_PATH)
        .http_only(true)
        .secure(true)
        .same_site(SameSite::Lax)
        .max_age(
            std::time::Duration::from_secs((LOGIN_TTL + CONSENT_TTL) as u64)
                .try_into()
                .expect("short OAuth cookie lifetime"),
        )
        .build()
}
pub async fn authorize(
    State(state): State<AppState>,
    jar: CookieJar,
    Query(q): Query<Authorize>,
) -> Response {
    let c = match cfg(&state) {
        Ok(c) => c,
        Err(r) => return r,
    };
    if q.client_id != c.client_id
        || q.redirect_uri != c.redirect_uri
        || q.resource != c.resource()
        || q.response_type != "code"
        || q.code_challenge_method != "S256"
        || !valid_challenge(&q.code_challenge)
        || q.state.is_empty()
        || q.state.len() > 2048
    {
        return bad("invalid_request");
    }
    let Some(scope) = scope(q.scope.as_deref()) else {
        return bad("invalid_scope");
    };
    let request = AuthorizationRequest {
        client_id: q.client_id,
        redirect_uri: q.redirect_uri,
        state: q.state,
        challenge: q.code_challenge,
        resource: q.resource,
        scope,
    };
    let browser = generate_opaque_token();
    let entra_state = generate_opaque_token();
    let nonce = generate_opaque_token();
    let pkce = crate::oidc::generate_pkce();
    let mut entra = state.config.entra.clone();
    entra.redirect_uri = c.entra_callback();
    let url = match crate::oidc::build_authorize_url(&entra, &entra_state, &nonce, &pkce.challenge)
    {
        Ok(u) => u,
        Err(_) => return internal(),
    };
    let flow = Flow {
        request,
        user_id: None,
        tenant_id: None,
        browser_hash: Some(hash_session_token(&browser)),
        entra_nonce: Some(nonce),
        entra_verifier: Some(pkce.verifier),
    };
    if mcp_oauth::store_flow(&state.pool, "login", &entra_state, &flow, LOGIN_TTL)
        .await
        .is_err()
    {
        return internal();
    }
    secure(
        (
            jar.add(flow_cookie(&entra_state, browser)),
            Redirect::to(&url),
        )
            .into_response(),
    )
}
#[derive(Deserialize)]
pub struct Callback {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
}
fn html_escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}
pub async fn entra_callback(
    State(state): State<AppState>,
    jar: CookieJar,
    Query(q): Query<Callback>,
) -> Response {
    let c = match cfg(&state) {
        Ok(c) => c,
        Err(r) => return r,
    };
    let Some(s) = q.state.filter(|s| valid_challenge(s)) else {
        return bad("invalid_request");
    };
    let Some(browser) = bound_cookie(&jar, &s) else {
        tracing::warn!(
            reason = "login_cookie_missing_or_invalid",
            "MCP OAuth callback rejected"
        );
        return bad("invalid_request");
    };
    let mut flow = match mcp_oauth::take_flow(&state.pool, "login", &s, &browser).await {
        Ok(Some(f)) => f,
        Ok(None) => {
            let reason = mcp_oauth::flow_rejection_reason(&state.pool, "login", &s, &browser).await;
            tracing::warn!(reason, "MCP OAuth callback rejected");
            return bad("invalid_request");
        }
        Err(_) => return internal(),
    };
    if !valid_target(c, &flow.request) {
        return bad("invalid_request");
    }
    if q.error.is_some() {
        return redirect(c, &flow.request, "error", "access_denied");
    }
    let (Some(code), Some(verifier), Some(nonce)) =
        (q.code, flow.entra_verifier.take(), flow.entra_nonce.take())
    else {
        return bad("invalid_request");
    };
    let mut entra = state.config.entra.clone();
    entra.redirect_uri = c.entra_callback();
    let claims = match crate::oidc::exchange_code_and_verify(&entra, &code, &verifier, &nonce).await
    {
        Ok(claims) => claims,
        Err(_) => return redirect(c, &flow.request, "error", "access_denied"),
    };
    let email = match crate::oidc::verified_unijorge_email(&claims, &entra.tenant_id) {
        Ok(e) => e,
        Err(_) => return redirect(c, &flow.request, "error", "access_denied"),
    };
    let display = claims.name.unwrap_or_else(|| email.clone());
    let bootstrap = email.eq_ignore_ascii_case(&state.config.bootstrap_admin_email);
    // Same institutional identity and onboarding as the website, with no browser session required.
    let (user, _) = match upsert_user_and_nite_membership(
        &state.pool,
        UpsertUserParams {
            issuer: &claims.iss,
            subject: &claims.sub,
            email: &email,
            display_name: &display,
            default_tenant_id: state.default_tenant_id,
            desired_role_if_new: if bootstrap { Role::Admin } else { Role::User },
            force_role: bootstrap.then_some(Role::Admin),
        },
    )
    .await
    {
        Ok(u) => u,
        Err(_) => return internal(),
    };
    let active=sqlx::query_scalar::<_,i32>("SELECT 1 FROM users u JOIN tenant_memberships m ON m.user_id=u.id JOIN tenants t ON t.id=m.tenant_id WHERE u.id=$1 AND t.id=$2 AND u.status='active' AND t.status='active'")
        .bind(user).bind(state.default_tenant_id).fetch_optional(&state.pool).await;
    match active {
        Ok(Some(_)) => {}
        Ok(None) => return redirect(c, &flow.request, "error", "access_denied"),
        Err(_) => return internal(),
    }
    flow.user_id = Some(user);
    flow.tenant_id = Some(state.default_tenant_id);
    let consent = generate_opaque_token();
    // Keep the already verified per-attempt browser binding. In particular,
    // do not rely on a second Set-Cookie being accepted on the Entra callback.
    // The separate one-time consent token still requires this exact cookie.
    if mcp_oauth::store_flow(&state.pool, "consent", &consent, &flow, CONSENT_TTL)
        .await
        .is_err()
    {
        return internal();
    }
    let lifetime = if flow.request.scope == OFFLINE_SCOPE {
        "A conexão poderá renovar o acesso por até 30 dias."
    } else {
        "O acesso será válido por 15 minutos."
    };
    let html = format!(
        r#"<!doctype html><html lang="pt-BR"><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>Autorizar ChatGPT | Nightly</title>
<style>body{{font:16px system-ui;background:#12151d;color:#e3e8ef;margin:0;display:grid;min-height:100vh;place-items:center}}main{{max-width:480px;margin:24px;padding:32px;border:1px solid #394252;border-radius:16px;background:#1a202b}}p{{line-height:1.55;color:#c3ccda}}button{{cursor:pointer;padding:12px 20px;border-radius:8px;border:1px solid #65768f;font:inherit;margin-right:8px}}.allow{{background:#3282ce;color:white;border-color:#3282ce}}</style>
<main><h1>Conectar ChatGPT ao Nightly</h1><p>Conta institucional: <strong>{}</strong></p><p>O ChatGPT poderá consultar seus projetos, recursos, cotas, tarefas e aprovações. Nenhuma alteração na infraestrutura será permitida.</p><p>Os dados consultados poderão ser enviados ao cliente de IA. {} Você poderá revogar a conexão no Nightly.</p>
<form method="post" action="/api/v1/mcp/oauth/consent"><input type="hidden" name="token" value="{}"><input type="hidden" name="login_state" value="{}"><button class="allow" name="decision" value="allow">Autorizar</button><button name="decision" value="deny">Cancelar</button></form></main></html>"#,
        html_escape(&email),
        lifetime,
        consent,
        s
    );
    consent_page(html)
}
#[derive(Deserialize)]
pub struct Consent {
    token: String,
    login_state: String,
    decision: String,
}
fn consent_origin_allowed(headers: &HeaderMap, issuer: &str) -> bool {
    let mut origins = headers.get_all(header::ORIGIN).iter();
    match origins.next() {
        None => true,
        Some(origin) => origins.next().is_none() && origin.to_str().ok() == Some(issuer),
    }
}
fn rejected_consent(reason: &'static str, status: StatusCode) -> Response {
    tracing::warn!(reason, "MCP OAuth consent rejected");
    failure(status, "invalid_request")
}
pub async fn consent(
    State(state): State<AppState>,
    jar: CookieJar,
    headers: HeaderMap,
    Form(q): Form<Consent>,
) -> Response {
    let c = match cfg(&state) {
        Ok(c) => c,
        Err(r) => return r,
    };
    if !consent_origin_allowed(&headers, &c.issuer) {
        return rejected_consent("origin_mismatch", StatusCode::FORBIDDEN);
    }
    if !valid_challenge(&q.token)
        || !valid_challenge(&q.login_state)
        || !matches!(q.decision.as_str(), "allow" | "deny")
    {
        return rejected_consent("invalid_form", StatusCode::BAD_REQUEST);
    }
    let Some(browser) = bound_cookie(&jar, &q.login_state) else {
        return rejected_consent("login_cookie_missing_on_consent", StatusCode::BAD_REQUEST);
    };
    let mut flow = match mcp_oauth::take_flow(&state.pool, "consent", &q.token, &browser).await {
        Ok(Some(f)) => f,
        Ok(None) => {
            let reason =
                mcp_oauth::flow_rejection_reason(&state.pool, "consent", &q.token, &browser).await;
            return rejected_consent(reason, StatusCode::BAD_REQUEST);
        }
        Err(_) => return internal(),
    };
    if !valid_target(c, &flow.request) {
        return rejected_consent("client_or_redirect_mismatch", StatusCode::BAD_REQUEST);
    }
    if q.decision == "deny" {
        return (
            jar.remove(flow_cookie(&q.login_state, String::new())),
            redirect(c, &flow.request, "error", "access_denied"),
        )
            .into_response();
    }
    let code = generate_opaque_token();
    flow.browser_hash = None;
    if mcp_oauth::store_flow(&state.pool, "code", &code, &flow, 120)
        .await
        .is_err()
    {
        return internal();
    }
    tracing::info!("MCP OAuth consent accepted");
    (
        jar.remove(flow_cookie(&q.login_state, String::new())),
        redirect(c, &flow.request, "code", &code),
    )
        .into_response()
}
fn client_auth(
    c: &McpOAuthConfig,
    headers: &HeaderMap,
    client: Option<&str>,
    secret: Option<&str>,
) -> bool {
    let mut values = headers.get_all(header::AUTHORIZATION).iter();
    let (id, key) = if let Some(value) = values.next() {
        if values.next().is_some() || client.is_some_and(|id| id != c.client_id) || secret.is_some()
        {
            return false;
        }
        let Some((scheme, encoded)) = value.to_str().ok().and_then(|v| v.split_once(' ')) else {
            return false;
        };
        if !scheme.eq_ignore_ascii_case("basic") {
            return false;
        }
        let Ok(bytes) = STANDARD.decode(encoded) else {
            return false;
        };
        let Ok(decoded) = String::from_utf8(bytes) else {
            return false;
        };
        let Some((id, key)) = decoded.split_once(':') else {
            return false;
        };
        (id.to_owned(), key.to_owned())
    } else {
        let (Some(id), Some(key)) = (client, secret) else {
            return false;
        };
        (id.to_owned(), key.to_owned())
    };
    id == c.client_id
        && bool::from(
            Sha256::digest(key.as_bytes())
                .ct_eq(&Sha256::digest(c.client_secret.expose_secret().as_bytes())),
        )
}
#[derive(Deserialize)]
pub struct TokenForm {
    grant_type: String,
    client_id: Option<String>,
    client_secret: Option<String>,
    resource: Option<String>,
    code: Option<String>,
    redirect_uri: Option<String>,
    code_verifier: Option<String>,
    refresh_token: Option<String>,
    scope: Option<String>,
}
pub async fn token(
    State(state): State<AppState>,
    headers: HeaderMap,
    Form(q): Form<TokenForm>,
) -> Response {
    let c = match cfg(&state) {
        Ok(c) => c,
        Err(r) => return r,
    };
    if !client_auth(
        c,
        &headers,
        q.client_id.as_deref(),
        q.client_secret.as_deref(),
    ) {
        return invalid_client();
    }
    let resource = c.resource();
    if q.resource.as_deref().is_some_and(|r| r != resource) {
        return bad("invalid_target");
    }
    let issued = match q.grant_type.as_str() {
        "authorization_code" => {
            if q.resource.as_deref() != Some(&resource) {
                return bad("invalid_target");
            }
            let (Some(code), Some(uri), Some(verifier)) = (q.code, q.redirect_uri, q.code_verifier)
            else {
                return bad("invalid_request");
            };
            if uri != c.redirect_uri || code.len() != 43 || !valid_verifier(&verifier) {
                return bad("invalid_grant");
            }
            let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
            mcp_oauth::exchange(
                &state.pool,
                &code,
                &c.client_id,
                &uri,
                &resource,
                &challenge,
            )
            .await
        }
        "refresh_token" => {
            let Some(token) = q
                .refresh_token
                .filter(|t| t.starts_with("nite_ort_") && t.len() == 52)
            else {
                return bad("invalid_grant");
            };
            if q.scope
                .as_deref()
                .is_some_and(|s| scope(Some(s)).as_deref() != Some(OFFLINE_SCOPE))
            {
                return bad("invalid_scope");
            }
            mcp_oauth::refresh(&state.pool, &token, &c.client_id, &resource).await
        }
        _ => return bad("unsupported_grant_type"),
    };
    match issued {
        Ok(Some(t)) => secure(Json(t).into_response()),
        Ok(None) => bad("invalid_grant"),
        Err(_) => internal(),
    }
}
#[derive(Deserialize)]
pub struct RevokeForm {
    token: String,
    client_id: Option<String>,
    client_secret: Option<String>,
}
pub async fn revoke(
    State(state): State<AppState>,
    headers: HeaderMap,
    Form(q): Form<RevokeForm>,
) -> Response {
    let c = match cfg(&state) {
        Ok(c) => c,
        Err(r) => return r,
    };
    if !client_auth(
        c,
        &headers,
        q.client_id.as_deref(),
        q.client_secret.as_deref(),
    ) {
        return invalid_client();
    }
    match mcp_oauth::revoke_credential(&state.pool, &q.token, &c.client_id, &c.resource()).await {
        Ok(()) => secure(StatusCode::OK.into_response()),
        Err(_) => internal(),
    }
}
#[utoipa::path(get,path="/api/v1/mcp/oauth/connections",responses((status=200,body=nightly_api_contract::McpOAuthConnectionsDto),(status=401)))]
pub async fn connections(
    State(state): State<AppState>,
    jar: CookieJar,
) -> Result<Response, ApiError> {
    let auth = require_auth(&state, &jar).await?;
    let connections = mcp_oauth::connections(&state.pool, &auth).await?;
    Ok(reply(
        json!({"enabled":state.config.mcp_oauth.is_some(),"connections":connections}),
    ))
}
#[utoipa::path(delete,path="/api/v1/mcp/oauth/connections/{id}",params(("id"=Uuid,Path)),responses((status=204),(status=401),(status=403)))]
pub async fn revoke_connection(
    State(state): State<AppState>,
    jar: CookieJar,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, ApiError> {
    let auth = require_auth(&state, &jar).await?;
    require_csrf(&auth, &headers)?;
    mcp_oauth::revoke(&state.pool, &auth, id).await?;
    Ok(StatusCode::NO_CONTENT)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parallel_oauth_flows_have_independent_browser_bindings() {
        let first = generate_opaque_token();
        let second = generate_opaque_token();
        let first_browser = generate_opaque_token();
        let second_browser = generate_opaque_token();
        let login = flow_cookie(&first, first_browser.clone());
        let other = flow_cookie(&second, second_browser.clone());
        assert_ne!(login.name(), other.name());
        assert_eq!(login.http_only(), Some(true));
        assert_eq!(login.secure(), Some(true));
        assert_eq!(login.same_site(), Some(SameSite::Lax));
        assert_eq!(
            login.max_age().unwrap().whole_seconds(),
            LOGIN_TTL + CONSENT_TTL
        );
        // Exercise actual Set-Cookie serialization and a subsequent Cookie
        // request, not just the in-memory cookie representation.
        let response = (
            CookieJar::new().add(login).add(other),
            StatusCode::SEE_OTHER,
        )
            .into_response();
        let sent = response
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .map(|value| value.to_str().unwrap().split(';').next().unwrap())
            .collect::<Vec<_>>()
            .join("; ");
        let mut headers = HeaderMap::new();
        headers.insert(header::COOKIE, sent.parse().unwrap());
        let jar = CookieJar::from_headers(&headers);
        // Both the Entra callback and the consent POST use the same selector.
        assert_eq!(bound_cookie(&jar, &first), Some(first_browser.clone()));
        assert_eq!(bound_cookie(&jar, &second), Some(second_browser.clone()));
        assert_ne!(
            hash_session_token(&first_browser),
            hash_session_token(&second_browser)
        );
        let consent_token = generate_opaque_token();
        assert!(bound_cookie(&jar, &consent_token).is_none());
        let jar = jar.remove(flow_cookie(&first, String::new()));
        assert!(bound_cookie(&jar, &first).is_none());
        assert_eq!(bound_cookie(&jar, &second), Some(second_browser));
    }
    #[test]
    fn consent_page_preserves_form_origin_without_leaking_callback_query() {
        let page = consent_page("<form method=\"post\"></form>".into());
        assert_eq!(page.headers()[header::REFERRER_POLICY], "strict-origin");
        assert_eq!(page.headers()[header::CACHE_CONTROL], "no-store");
        assert_eq!(
            secure(StatusCode::OK.into_response()).headers()[header::REFERRER_POLICY],
            "no-referrer"
        );
        let issuer = "https://nightly.nite.tec.br";
        let mut headers = HeaderMap::new();
        headers.insert(header::ORIGIN, issuer.parse().unwrap());
        assert!(consent_origin_allowed(&headers, issuer));
        headers.insert(header::ORIGIN, "null".parse().unwrap());
        assert!(!consent_origin_allowed(&headers, issuer));
        headers.insert(header::ORIGIN, "https://example.org".parse().unwrap());
        assert!(!consent_origin_allowed(&headers, issuer));
        headers.insert(header::ORIGIN, issuer.parse().unwrap());
        headers.append(header::ORIGIN, issuer.parse().unwrap());
        assert!(!consent_origin_allowed(&headers, issuer));
    }
    #[test]
    fn scope_and_pkce_are_strict() {
        assert_eq!(scope(None).as_deref(), Some(OFFLINE_SCOPE));
        assert!(scope(Some("mcp:write")).is_none());
        assert!(scope(Some("mcp:read admin")).is_none());
        let p = crate::oidc::generate_pkce();
        assert!(valid_challenge(&p.challenge));
        assert!(valid_verifier(&p.verifier));
        assert!(!valid_verifier("short"));
        assert!(!valid_challenge("not-a-challenge"));
    }
    #[test]
    fn client_binding_and_secret() {
        let c = McpOAuthConfig {
            issuer: "https://nightly.nite.tec.br".into(),
            client_id: "chatgpt".into(),
            client_secret: "01234567890123456789012345678901".into(),
            redirect_uri: "https://chatgpt.com/connector_platform_oauth_redirect".into(),
        };
        let mut req = AuthorizationRequest {
            client_id: c.client_id.clone(),
            resource: c.resource(),
            redirect_uri: c.redirect_uri.clone(),
            state: "s".into(),
            challenge: "c".into(),
            scope: SCOPE.into(),
        };
        assert!(valid_target(&c, &req));
        req.redirect_uri.push_str("?other=true");
        assert!(!valid_target(&c, &req));
        let mut h = HeaderMap::new();
        assert!(!client_auth(&c, &h, Some("chatgpt"), Some("wrong")));
        assert!(client_auth(
            &c,
            &h,
            Some("chatgpt"),
            Some(c.client_secret.expose_secret())
        ));
        h.insert(
            header::AUTHORIZATION,
            format!(
                "Basic {}",
                STANDARD.encode(format!("chatgpt:{}", c.client_secret.expose_secret()))
            )
            .parse()
            .unwrap(),
        );
        assert!(client_auth(&c, &h, None, None));
        assert!(client_auth(&c, &h, Some("chatgpt"), None));
        assert!(!client_auth(&c, &h, Some("other"), None));
    }
}
