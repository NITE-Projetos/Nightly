//! Browser-approved, one-time pairing for local AI clients.
use crate::routes::{ApiError, require_auth};
use axum::{
    Form, Json,
    extract::{Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{Html, IntoResponse, Redirect, Response},
};
use axum_extra::extract::CookieJar;
use nightly_application::AppState;
use nightly_domain::DomainError;
use nightly_infrastructure::db::mcp_pair as db;
use serde::Deserialize;
use serde_json::{Value, json};
use subtle::ConstantTimeEq;
use uuid::Uuid;

fn enabled(state: &AppState) -> Result<(), ApiError> {
    if state.config.mcp_pairing_enabled {
        Ok(())
    } else {
        Err(DomainError::NotFound("emparelhamento MCP desabilitado".into()).into())
    }
}

fn origin(state: &AppState) -> String {
    url::Url::parse(&state.config.frontend_origin)
        .map(|u| u.origin().ascii_serialization())
        .unwrap_or_default()
}

fn same_origin(state: &AppState, headers: &HeaderMap, required: bool) -> bool {
    (!required || headers.contains_key(header::ORIGIN))
        && crate::mcp::origin_allowed(headers, &origin(state))
}

fn safe(mut response: Response) -> Response {
    let h = response.headers_mut();
    h.insert(header::CACHE_CONTROL, "no-store".parse().unwrap());
    h.insert(header::REFERRER_POLICY, "strict-origin".parse().unwrap());
    h.insert(header::X_CONTENT_TYPE_OPTIONS, "nosniff".parse().unwrap());
    h.insert(header::X_FRAME_OPTIONS, "DENY".parse().unwrap());
    h.insert(header::CONTENT_SECURITY_POLICY,"default-src 'none'; form-action 'self'; frame-ancestors 'none'; base-uri 'none'; style-src 'unsafe-inline'".parse().unwrap());
    response
}

fn reply(value: Value) -> Response {
    safe(Json(value).into_response())
}

pub async fn status(State(state): State<AppState>, jar: CookieJar) -> Result<Response, ApiError> {
    let auth = require_auth(&state, &jar).await?;
    Ok(reply(json!({
        "enabled":state.config.mcp_pairing_enabled,
        "cluster_access":db::can_access_cluster(&auth),
        "proposals_enabled":state.config.mcp_proposals_enabled
    })))
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn page(title: &str, body: String) -> Response {
    safe(Html(format!(r#"<!doctype html><html lang="pt-BR"><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>{}</title>
    <style>body{{font:16px system-ui,sans-serif;background:#101827;color:#e4eaf4;margin:0;padding:2rem}}main{{max-width:36rem;margin:3rem auto;padding:1.8rem;background:#192435;border:1px solid #314056;border-radius:14px}}a{{color:#9cc8ff}}button{{background:#2563eb;border:0;border-radius:6px;padding:.7rem 1.1rem;color:white;font:inherit;cursor:pointer}}code{{font-size:1.3rem;letter-spacing:.09em}}.warn{{color:#ffd59c}}li{{margin:1rem 0}}small{{color:#b4c3d8}}</style><main><h1>{}</h1>{}</main></html>"#,escape(title),escape(title),body)).into_response())
}

fn form_ok(origin: &str, headers: &HeaderMap, expected: &str, supplied: &str) -> bool {
    headers.contains_key(header::ORIGIN)
        && crate::mcp::origin_allowed(headers, origin)
        && !expected.is_empty()
        && bool::from(expected.as_bytes().ct_eq(supplied.as_bytes()))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StartRequest {
    client_name: String,
    scope: String,
}

pub async fn start(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<StartRequest>,
) -> Result<Response, ApiError> {
    enabled(&state)?;
    if !same_origin(&state, &headers, false) {
        return Err(DomainError::Forbidden("origem invalida".into()).into());
    }
    let client = req.client_name.trim();
    if client.is_empty()
        || client.len() > 64
        || !client
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b" ._-()".contains(&b))
        || !matches!(
            req.scope.as_str(),
            "read" | "propose" | "cluster_read" | "cluster_propose"
        )
    {
        return Err(DomainError::Validation("cliente ou escopo invalido".into()).into());
    }
    if db::proposal_scope(&req.scope) && !state.config.mcp_proposals_enabled {
        return Err(DomainError::Forbidden("propostas MCP desabilitadas".into()).into());
    }
    let pair = db::start(&state.pool, client, &req.scope).await?;
    let verification = format!(
        "{}/api/v1/mcp/pair/authorize?code={}",
        origin(&state),
        pair.browser_code
    );
    Ok(reply(
        json!({"device_code":pair.device_code,"verification_uri_complete":verification,
        "user_code":&pair.browser_code[..8],"expires_in":300,"interval":3}),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CodeQuery {
    code: String,
}

pub async fn authorize(
    State(state): State<AppState>,
    jar: CookieJar,
    Query(q): Query<CodeQuery>,
) -> Result<Response, ApiError> {
    enabled(&state)?;
    if !db::valid_code(&q.code) {
        return Ok(page(
            "Conexão indisponível",
            "<p>Inicie uma nova conexão no seu cliente.</p>".into(),
        ));
    }
    let auth = match require_auth(&state, &jar).await {
        Ok(auth) => auth,
        Err(ApiError(DomainError::Unauthorized(_))) => {
            return Ok(page(
                "Entre no Nightly",
                format!(
                    "<p>Abra o Nightly em outra aba, entre com sua conta institucional e retorne aqui.</p><p><a href=\"/login\" target=\"_blank\" rel=\"noopener noreferrer\">Entrar no Nightly</a></p><p><a href=\"/api/v1/mcp/pair/authorize?code={}\">Já entrei, continuar</a></p>",
                    escape(&q.code)
                ),
            ));
        }
        Err(error) => return Err(error),
    };
    let Some(info) = db::info(&state.pool, &q.code).await? else {
        return Ok(page(
            "Conexão indisponível",
            "<p>O código expirou ou já foi utilizado. Inicie outra conexão no cliente.</p>".into(),
        ));
    };
    if db::proposal_scope(&info.scope) && !state.config.mcp_proposals_enabled {
        return Ok(page(
            "Propostas desabilitadas",
            "<p>Inicie uma conexão somente leitura.</p>".into(),
        ));
    }
    if db::cluster_scope(&info.scope) && !db::can_access_cluster(&auth) {
        return Err(DomainError::Forbidden("acesso global exige administrador NITE".into()).into());
    }
    let scope = match info.scope.as_str() {
        "cluster_propose" => {
            "ADMINISTRATIVO: inventário de todo o datacenter, incluindo recursos sem projeto, e propostas de operações. Execução exige aprovação humana no portal."
        }
        "cluster_read" => {
            "ADMINISTRATIVO: somente leitura do datacenter inteiro, incluindo recursos sem projeto e projetos do NITE."
        }
        "propose" => {
            "Leitura e propostas de alterações nos seus projetos; execução exige aprovação no portal."
        }
        _ => "Somente leitura dos seus projetos e cotas.",
    };
    Ok(page(
        "Autorizar IA externa",
        format!(
            r#"<p>Conta: <strong>{}</strong></p><p>Cliente informado: <strong>{}</strong></p>
        <p>Confira se o código abaixo é o mesmo mostrado no cliente que você iniciou:</p><p><code>{}</code></p>
        <p>Permissão: <strong>{}</strong></p><p>Validade: 7 dias, revogável. A conexão não encerra automaticamente ao sair do portal.</p>
        <p class="warn">Autorize somente se você iniciou esta conexão e reconhece o código. Não aprove links enviados por terceiros.</p>
        <form method="post" action="/api/v1/mcp/pair/authorize"><input type="hidden" name="code" value="{}"><input type="hidden" name="csrf" value="{}"><button type="submit">Autorizar conexão</button></form>
        <p><a href="/ai">Cancelar (não autorizar)</a></p>"#,
            escape(&auth.email),
            escape(&info.client_name),
            escape(&q.code[..8]),
            scope,
            escape(&q.code),
            escape(&auth.csrf_token)
        ),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApprovalForm {
    code: String,
    csrf: String,
}

pub async fn approve(
    State(state): State<AppState>,
    jar: CookieJar,
    headers: HeaderMap,
    Form(form): Form<ApprovalForm>,
) -> Result<Response, ApiError> {
    enabled(&state)?;
    let auth = require_auth(&state, &jar).await?;
    if !form_ok(&origin(&state), &headers, &auth.csrf_token, &form.csrf) {
        return Err(DomainError::Forbidden("origem ou CSRF invalido".into()).into());
    }
    if !db::approve(
        &state.pool,
        &form.code,
        &auth,
        state.config.mcp_proposals_enabled,
    )
    .await?
    {
        return Ok(page(
            "Conexão indisponível",
            "<p>O código expirou, já foi utilizado ou o escopo foi desabilitado.</p>".into(),
        ));
    }
    Ok(page("Conexão autorizada","<p>Volte ao seu cliente de IA. O token será entregue diretamente ao cliente, sem aparecer nesta página.</p><p><a href=\"/api/v1/mcp/pair/connections\">Gerenciar conexões</a></p>".into()))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PollRequest {
    device_code: String,
}

pub async fn poll(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<PollRequest>,
) -> Result<Response, ApiError> {
    enabled(&state)?;
    if !same_origin(&state, &headers, false) {
        return Err(DomainError::Forbidden("origem invalida".into()).into());
    }
    let result = db::poll(
        &state.pool,
        &req.device_code,
        state.config.is_dev_login_enabled(),
        state.config.mcp_proposals_enabled,
    )
    .await?;
    Ok(reply(match result {
        db::Poll::Pending => json!({"status":"authorization_pending"}),
        db::Poll::SlowDown => json!({"status":"slow_down"}),
        db::Poll::Expired => json!({"status":"expired_token"}),
        db::Poll::Denied => json!({"status":"access_denied"}),
        db::Poll::Issued {
            token,
            expires_at,
            scope,
        } => {
            json!({"status":"authorized","access_token":token,"token_type":"Bearer","expires_at":expires_at,"scope":scope})
        }
    }))
}

pub async fn connections(
    State(state): State<AppState>,
    jar: CookieJar,
) -> Result<Response, ApiError> {
    let auth = require_auth(&state, &jar).await?;
    let grants = db::list(&state.pool, &auth).await?;
    let mut body = format!(
        "<p>Conta: <strong>{}</strong></p><p>Conexões pareadas; revogar aqui bloqueia somente a conexão escolhida.</p>",
        escape(&auth.email)
    );
    if grants.is_empty() {
        body.push_str("<p>Nenhuma conexão ativa.</p>");
    }
    body.push_str("<ul>");
    for g in grants {
        body.push_str(&format!(r#"<li><strong>{}</strong><br><small>Escopo: {} · Expira: {}</small>
            <form method="post" action="/api/v1/mcp/pair/connections"><input type="hidden" name="id" value="{}"><input type="hidden" name="csrf" value="{}"><button type="submit">Revogar</button></form></li>"#,
            escape(&g.client_name),escape(&g.scope),escape(&g.expires_at.to_rfc3339()),g.id,escape(&auth.csrf_token)));
    }
    body.push_str("</ul><p><a href=\"/ai\">Voltar à IA</a></p>");
    Ok(page("Conexões de IA", body))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RevokeForm {
    id: Uuid,
    csrf: String,
}

pub async fn revoke(
    State(state): State<AppState>,
    jar: CookieJar,
    headers: HeaderMap,
    Form(form): Form<RevokeForm>,
) -> Result<Response, ApiError> {
    let auth = require_auth(&state, &jar).await?;
    if !form_ok(&origin(&state), &headers, &auth.csrf_token, &form.csrf) {
        return Err(DomainError::Forbidden("origem ou CSRF invalido".into()).into());
    }
    db::revoke(&state.pool, &auth, form.id).await?;
    Ok(safe(
        Redirect::to("/api/v1/mcp/pair/connections").into_response(),
    ))
}

fn artifact(content: &'static str, filename: &'static str) -> Response {
    safe(
        (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, "text/plain; charset=utf-8"),
                (header::CONTENT_DISPOSITION, filename),
            ],
            content,
        )
            .into_response(),
    )
}
pub async fn guide(State(state): State<AppState>) -> Result<Response, ApiError> {
    enabled(&state)?;
    Ok(artifact(
        include_str!("../../../docs/NIGHTLY-IA.md"),
        "attachment; filename=\"NIGHTLY-IA.md\"",
    ))
}
pub async fn client(State(state): State<AppState>) -> Result<Response, ApiError> {
    enabled(&state)?;
    Ok(artifact(
        include_str!("../../../scripts/nightly_mcp.py"),
        "attachment; filename=\"nightly_mcp.py\"",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn escapes_untrusted_client_and_account_names() {
        assert_eq!(escape("<script>&\"'"), "&lt;script&gt;&amp;&quot;&#39;");
        assert!(!db::valid_code("invalid"));
        assert!(db::valid_code(&"a".repeat(43)));
    }
    #[test]
    fn consent_page_is_not_embeddable_or_cacheable() {
        let response = page("Test", "<form></form>".into());
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        assert_eq!(response.headers()[header::X_FRAME_OPTIONS], "DENY");
        assert_eq!(response.headers()[header::REFERRER_POLICY], "strict-origin");
    }
    #[test]
    fn consent_requires_explicit_same_origin_and_valid_csrf() {
        let origin = "https://nightly.nite.tec.br";
        let mut headers = HeaderMap::new();
        assert!(!form_ok(origin, &headers, "csrf", "csrf"));
        headers.insert(header::ORIGIN, "https://example.invalid".parse().unwrap());
        assert!(!form_ok(origin, &headers, "csrf", "csrf"));
        headers.insert(header::ORIGIN, origin.parse().unwrap());
        assert!(!form_ok(origin, &headers, "", ""));
        assert!(!form_ok(origin, &headers, "csrf", "wrong"));
        assert!(form_ok(origin, &headers, "csrf", "csrf"));
        headers.append(header::ORIGIN, origin.parse().unwrap());
        assert!(!form_ok(origin, &headers, "csrf", "csrf"));
    }
}
