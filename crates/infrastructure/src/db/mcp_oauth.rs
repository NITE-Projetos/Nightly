use crate::{
    InfraError,
    db::auth::{generate_opaque_token, hash_session_token},
};
use chrono::{DateTime, Utc};
use nightly_domain::{AuthContext, Role};
use serde::{Deserialize, Serialize};
use sqlx::{PgPool, Postgres, Row, Transaction};
use uuid::Uuid;

#[derive(Clone, Serialize, Deserialize)]
pub struct AuthorizationRequest {
    pub client_id: String,
    pub redirect_uri: String,
    pub state: String,
    pub challenge: String,
    pub resource: String,
    pub scope: String,
}
pub struct Flow {
    pub request: AuthorizationRequest,
    pub user_id: Option<Uuid>,
    pub tenant_id: Option<Uuid>,
    pub browser_hash: Option<String>,
    pub entra_nonce: Option<String>,
    pub entra_verifier: Option<String>,
}
pub async fn store_flow(
    pool: &PgPool,
    kind: &str,
    token: &str,
    flow: &Flow,
    ttl: i64,
) -> Result<(), InfraError> {
    sqlx::query("DELETE FROM mcp_oauth_flows WHERE expires_at<=NOW()")
        .execute(pool)
        .await?;
    let mut tx = pool.begin().await?;
    if let (Some(user), Some(tenant)) = (flow.user_id, flow.tenant_id)
        && !active(&mut tx, user, tenant).await?
    {
        return Err(nightly_domain::DomainError::Unauthorized("conta indisponivel".into()).into());
    }
    sqlx::query("INSERT INTO mcp_oauth_flows (token_hash,kind,request,user_id,tenant_id,browser_hash,entra_nonce,entra_verifier,expires_at) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,NOW()+make_interval(secs=>$9::double precision))")
    .bind(hash_session_token(token)).bind(kind).bind(sqlx::types::Json(&flow.request))
    .bind(flow.user_id).bind(flow.tenant_id).bind(&flow.browser_hash).bind(&flow.entra_nonce).bind(&flow.entra_verifier).bind(ttl as f64).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(())
}
pub async fn take_flow(
    pool: &PgPool,
    kind: &str,
    token: &str,
    browser: &str,
) -> Result<Option<Flow>, InfraError> {
    let row=sqlx::query("DELETE FROM mcp_oauth_flows WHERE token_hash=$1 AND kind=$2 AND browser_hash=$3 AND expires_at>NOW() RETURNING request,user_id,tenant_id,browser_hash,entra_nonce,entra_verifier")
    .bind(hash_session_token(token)).bind(kind).bind(hash_session_token(browser)).fetch_optional(pool).await?;
    Ok(row.map(|r| Flow {
        request: r
            .get::<sqlx::types::Json<AuthorizationRequest>, _>("request")
            .0,
        user_id: r.get("user_id"),
        tenant_id: r.get("tenant_id"),
        browser_hash: r.get("browser_hash"),
        entra_nonce: r.get("entra_nonce"),
        entra_verifier: r.get("entra_verifier"),
    }))
}
// Diagnostic only after a failed atomic take. Never return or log the token,
// cookie, or hashes; a missing row may already have been consumed or purged.
pub async fn flow_rejection_reason(
    pool: &PgPool,
    kind: &str,
    token: &str,
    browser: &str,
) -> &'static str {
    let result = sqlx::query_scalar::<_, String>("SELECT CASE WHEN expires_at<=NOW() THEN 'flow_expired' WHEN browser_hash IS DISTINCT FROM $3 THEN 'flow_cookie_mismatch' ELSE 'flow_unavailable' END FROM mcp_oauth_flows WHERE token_hash=$1 AND kind=$2")
        .bind(hash_session_token(token)).bind(kind).bind(hash_session_token(browser)).fetch_optional(pool).await;
    match result {
        Ok(Some(reason)) if reason == "flow_expired" => "flow_expired",
        Ok(Some(reason)) if reason == "flow_cookie_mismatch" => "flow_cookie_mismatch",
        Ok(Some(_)) => "flow_unavailable",
        Ok(None) => "flow_missing_or_consumed",
        Err(_) => "flow_diagnostic_unavailable",
    }
}
#[derive(Serialize)]
pub struct IssuedTokens {
    pub access_token: String,
    pub token_type: &'static str,
    pub expires_in: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refresh_token: Option<String>,
    pub scope: String,
}
fn tokens(scope: &str) -> IssuedTokens {
    IssuedTokens {
        access_token: format!("nite_oat_{}", generate_opaque_token()),
        token_type: "Bearer",
        expires_in: 900,
        refresh_token: scope
            .contains("offline_access")
            .then(|| format!("nite_ort_{}", generate_opaque_token())),
        scope: scope.to_owned(),
    }
}
async fn active(
    tx: &mut Transaction<'_, Postgres>,
    user: Uuid,
    tenant: Uuid,
) -> Result<bool, InfraError> {
    Ok(sqlx::query_scalar::<_,i32>("SELECT 1 FROM users u JOIN tenant_memberships m ON m.user_id=u.id JOIN tenants t ON t.id=m.tenant_id WHERE u.id=$1 AND t.id=$2 AND u.status='active' AND u.issuer<>'nightly-dev-local' AND t.status='active' FOR UPDATE OF u")
        .bind(user).bind(tenant).fetch_optional(&mut **tx).await?.is_some())
}
pub async fn exchange(
    pool: &PgPool,
    code: &str,
    client: &str,
    redirect: &str,
    resource: &str,
    challenge: &str,
) -> Result<Option<IssuedTokens>, InfraError> {
    sqlx::query("DELETE FROM mcp_oauth_grants WHERE expires_at<=NOW()")
        .execute(pool)
        .await?;
    let mut tx = pool.begin().await?;
    let hash = hash_session_token(code);
    let candidate = sqlx::query("SELECT user_id,tenant_id FROM mcp_oauth_flows WHERE token_hash=$1 AND kind='code' AND expires_at>NOW()
        AND request->>'client_id'=$2 AND request->>'redirect_uri'=$3 AND request->>'resource'=$4 AND request->>'challenge'=$5")
        .bind(&hash).bind(client).bind(redirect).bind(resource).bind(challenge).fetch_optional(&mut *tx).await?;
    let Some(candidate) = candidate else {
        return Ok(None);
    };
    let (Some(user), Some(tenant)) = (
        candidate.get::<Option<Uuid>, _>("user_id"),
        candidate.get::<Option<Uuid>, _>("tenant_id"),
    ) else {
        return Ok(None);
    };
    // Acquire the user lock first, in the same order as account disabling.
    if !active(&mut tx, user, tenant).await? {
        return Ok(None);
    }
    let row = sqlx::query("DELETE FROM mcp_oauth_flows WHERE token_hash=$1 AND kind='code' AND expires_at>NOW()
        AND request->>'client_id'=$2 AND request->>'redirect_uri'=$3 AND request->>'resource'=$4 AND request->>'challenge'=$5
        RETURNING request")
        .bind(&hash).bind(client).bind(redirect).bind(resource).bind(challenge).fetch_optional(&mut *tx).await?;
    let Some(row) = row else { return Ok(None) };
    let req = row
        .get::<sqlx::types::Json<AuthorizationRequest>, _>("request")
        .0;
    let result = tokens(&req.scope);
    let id:Uuid=sqlx::query_scalar("INSERT INTO mcp_oauth_grants (user_id,tenant_id,client_id,resource,scope,access_hash,refresh_hash,access_expires_at,expires_at)
        VALUES ($1,$2,$3,$4,$5,$6,$7,NOW()+INTERVAL '15 minutes',CASE WHEN $7::text IS NULL THEN NOW()+INTERVAL '15 minutes' ELSE NOW()+INTERVAL '30 days' END) RETURNING id")
        .bind(user).bind(tenant).bind(client).bind(resource).bind(&req.scope).bind(hash_session_token(&result.access_token))
        .bind(result.refresh_token.as_deref().map(hash_session_token)).fetch_one(&mut *tx).await?;
    audit(&mut tx, tenant, user, id, "mcp_oauth_connected").await?;
    tx.commit().await?;
    Ok(Some(result))
}
pub async fn refresh(
    pool: &PgPool,
    token: &str,
    client: &str,
    resource: &str,
) -> Result<Option<IssuedTokens>, InfraError> {
    let hash = hash_session_token(token);
    let mut tx = pool.begin().await?;
    // Lock user before grant to keep order consistent with account disabling.
    let candidate=sqlx::query("SELECT g.id,g.user_id,g.tenant_id FROM mcp_oauth_grants g WHERE g.refresh_hash=$1 AND g.client_id=$2 AND g.resource=$3 AND g.expires_at>NOW()")
        .bind(&hash).bind(client).bind(resource).fetch_optional(&mut *tx).await?;
    if let Some(row) = candidate {
        let user: Uuid = row.get("user_id");
        let tenant: Uuid = row.get("tenant_id");
        let id: Uuid = row.get("id");
        if !active(&mut tx, user, tenant).await? {
            return Ok(None);
        }
        let scope=sqlx::query_scalar::<_,String>("SELECT scope FROM mcp_oauth_grants WHERE id=$1 AND refresh_hash=$2 AND expires_at>NOW() FOR UPDATE")
            .bind(id).bind(&hash).fetch_optional(&mut *tx).await?;
        if let Some(scope) = scope {
            let mut result = tokens(&scope);
            sqlx::query("INSERT INTO mcp_oauth_spent_refresh (token_hash,grant_id) VALUES ($1,$2)")
                .bind(&hash)
                .bind(id)
                .execute(&mut *tx)
                .await?;
            let remaining: i64 = sqlx::query_scalar("UPDATE mcp_oauth_grants SET access_hash=$2,refresh_hash=$3,access_expires_at=LEAST(expires_at,NOW()+INTERVAL '15 minutes') WHERE id=$1 RETURNING GREATEST(0,FLOOR(EXTRACT(EPOCH FROM access_expires_at-NOW())))::bigint")
                .bind(id).bind(hash_session_token(&result.access_token)).bind(result.refresh_token.as_deref().map(hash_session_token)).fetch_one(&mut *tx).await?;
            result.expires_in = remaining as u64;
            tx.commit().await?;
            return Ok(Some(result));
        }
    }
    // A previously rotated credential was replayed. Invalidate its entire connection.
    let replay=sqlx::query("DELETE FROM mcp_oauth_grants g USING mcp_oauth_spent_refresh s WHERE s.token_hash=$1 AND s.grant_id=g.id AND g.client_id=$2 AND g.resource=$3 RETURNING g.id,g.user_id,g.tenant_id")
        .bind(&hash).bind(client).bind(resource).fetch_optional(&mut *tx).await?;
    if let Some(row) = replay {
        audit(
            &mut tx,
            row.get("tenant_id"),
            row.get("user_id"),
            row.get("id"),
            "mcp_oauth_refresh_replay",
        )
        .await?;
    }
    tx.commit().await?;
    Ok(None)
}
async fn audit(
    tx: &mut Transaction<'_, Postgres>,
    tenant: Uuid,
    user: Uuid,
    id: Uuid,
    action: &str,
) -> Result<(), InfraError> {
    sqlx::query("INSERT INTO audit_events(tenant_id,actor_kind,actor_id,action,policy_decision,correlation_id,payload,outcome) VALUES ($1,'user',$2,$3,'allowed',$4,'{}','succeeded')")
        .bind(tenant).bind(user.to_string()).bind(action).bind(id.to_string()).execute(&mut **tx).await?;
    Ok(())
}
pub async fn resolve(
    pool: &PgPool,
    token: &str,
    client: &str,
    resource: &str,
) -> Result<Option<AuthContext>, InfraError> {
    if !token.starts_with("nite_oat_") || token.len() != 52 {
        return Ok(None);
    }
    let row=sqlx::query("SELECT g.id,u.id AS user_id,u.email,u.display_name,t.id AS tenant_id,t.slug AS tenant_slug,t.name AS tenant_name
        FROM mcp_oauth_grants g JOIN users u ON u.id=g.user_id AND u.status='active' AND u.issuer<>'nightly-dev-local'
        JOIN tenants t ON t.id=g.tenant_id AND t.status='active' JOIN tenant_memberships m ON m.user_id=u.id AND m.tenant_id=t.id
        WHERE g.access_hash=$1 AND g.client_id=$2 AND g.resource=$3 AND g.access_expires_at>NOW() AND g.expires_at>NOW()")
        .bind(hash_session_token(token)).bind(client).bind(resource).fetch_optional(pool).await?;
    Ok(row.map(|r| AuthContext {
        user_id: r.get("user_id"),
        email: r.get("email"),
        display_name: r.get("display_name"),
        tenant_id: r.get("tenant_id"),
        tenant_slug: r.get("tenant_slug"),
        tenant_name: r.get("tenant_name"),
        role: Role::User,
        session_id: r.get("id"),
        csrf_token: String::new(),
    }))
}
#[derive(Serialize, sqlx::FromRow)]
pub struct Connection {
    pub id: Uuid,
    pub client_id: String,
    pub created_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
}
pub async fn connections(pool: &PgPool, auth: &AuthContext) -> Result<Vec<Connection>, InfraError> {
    Ok(sqlx::query_as("SELECT id,client_id,created_at,expires_at FROM mcp_oauth_grants WHERE user_id=$1 AND tenant_id=$2 AND expires_at>NOW() ORDER BY created_at DESC")
        .bind(auth.user_id).bind(auth.tenant_id).fetch_all(pool).await?)
}
pub async fn revoke(pool: &PgPool, auth: &AuthContext, id: Uuid) -> Result<(), InfraError> {
    let mut tx = pool.begin().await?;
    let deleted =
        sqlx::query("DELETE FROM mcp_oauth_grants WHERE id=$1 AND user_id=$2 AND tenant_id=$3")
            .bind(id)
            .bind(auth.user_id)
            .bind(auth.tenant_id)
            .execute(&mut *tx)
            .await?;
    if deleted.rows_affected() > 0 {
        audit(
            &mut tx,
            auth.tenant_id,
            auth.user_id,
            id,
            "mcp_oauth_revoked",
        )
        .await?
    }
    tx.commit().await?;
    Ok(())
}
pub async fn revoke_credential(
    pool: &PgPool,
    token: &str,
    client: &str,
    resource: &str,
) -> Result<(), InfraError> {
    let mut tx = pool.begin().await?;
    let row=sqlx::query("DELETE FROM mcp_oauth_grants WHERE (access_hash=$1 OR refresh_hash=$1) AND client_id=$2 AND resource=$3 RETURNING id,user_id,tenant_id")
        .bind(hash_session_token(token)).bind(client).bind(resource).fetch_optional(&mut *tx).await?;
    if let Some(r) = row {
        audit(
            &mut tx,
            r.get("tenant_id"),
            r.get("user_id"),
            r.get("id"),
            "mcp_oauth_revoked",
        )
        .await?
    }
    tx.commit().await?;
    Ok(())
}
