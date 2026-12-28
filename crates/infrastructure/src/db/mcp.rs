use crate::{
    InfraError,
    db::auth::{generate_opaque_token, hash_session_token},
};
use chrono::{DateTime, Utc};
use nightly_domain::{AuthContext, DomainError, Role};
use sqlx::{PgPool, Row};

pub async fn issue(
    pool: &PgPool,
    auth: &AuthContext,
) -> Result<(String, DateTime<Utc>), InfraError> {
    issue_scoped(pool, auth, false).await
}

pub async fn issue_scoped(
    pool: &PgPool,
    auth: &AuthContext,
    proposals: bool,
) -> Result<(String, DateTime<Utc>), InfraError> {
    let scope = if proposals { "propose" } else { "read" };
    let mut tx = pool.begin().await?;
    // Serialize issuance with account disabling and confirm tenant membership is still active.
    let active: Option<i32> = sqlx::query_scalar(
        "SELECT 1 FROM users u JOIN tenant_memberships m ON m.user_id=u.id
         JOIN tenants t ON t.id=m.tenant_id
         WHERE u.id=$1 AND t.id=$2 AND u.status='active' AND t.status='active'
         FOR UPDATE OF u",
    )
    .bind(auth.user_id)
    .bind(auth.tenant_id)
    .fetch_optional(&mut *tx)
    .await?;
    if active.is_none() {
        return Err(DomainError::Unauthorized("conta indisponivel".into()).into());
    }
    let token = format!("nite_mcp_{}", generate_opaque_token());
    let expiry = sqlx::query_scalar(
        "INSERT INTO mcp_read_tokens (tenant_id,user_id,token_hash,expires_at,scope)
         VALUES ($1,$2,$3,NOW()+INTERVAL '7 days',$4)
         ON CONFLICT (tenant_id,user_id) DO UPDATE SET id=gen_random_uuid(),
         token_hash=EXCLUDED.token_hash, expires_at=EXCLUDED.expires_at, scope=EXCLUDED.scope, created_at=NOW()
         RETURNING expires_at",
    )
    .bind(auth.tenant_id)
    .bind(auth.user_id)
    .bind(hash_session_token(&token))
    .bind(scope)
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query("INSERT INTO audit_events (tenant_id,actor_kind,actor_id,action,policy_decision,correlation_id,payload,outcome)
        VALUES ($1,'user',$2,'mcp_token_issued','allowed',gen_random_uuid()::text,jsonb_build_object('scope',$3::text),'succeeded')")
        .bind(auth.tenant_id).bind(auth.user_id.to_string()).bind(scope).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok((token, expiry))
}
pub async fn status(
    pool: &PgPool,
    auth: &AuthContext,
) -> Result<Option<DateTime<Utc>>, InfraError> {
    Ok(sqlx::query_scalar("SELECT expires_at FROM mcp_read_tokens WHERE tenant_id=$1 AND user_id=$2 AND expires_at>NOW()")
        .bind(auth.tenant_id).bind(auth.user_id).fetch_optional(pool).await?)
}
pub async fn token_scope(pool: &PgPool, auth: &AuthContext) -> Result<Option<String>, InfraError> {
    Ok(sqlx::query_scalar(
        "SELECT scope FROM mcp_read_tokens WHERE tenant_id=$1 AND user_id=$2 AND expires_at>NOW()",
    )
    .bind(auth.tenant_id)
    .bind(auth.user_id)
    .fetch_optional(pool)
    .await?)
}
pub async fn revoke(pool: &PgPool, auth: &AuthContext) -> Result<(), InfraError> {
    let mut tx = pool.begin().await?;
    let deleted = sqlx::query("DELETE FROM mcp_read_tokens WHERE tenant_id=$1 AND user_id=$2")
        .bind(auth.tenant_id)
        .bind(auth.user_id)
        .execute(&mut *tx)
        .await?;
    if deleted.rows_affected() > 0 {
        sqlx::query("INSERT INTO audit_events (tenant_id,actor_kind,actor_id,action,policy_decision,correlation_id,payload,outcome)
            VALUES ($1,'user',$2,'mcp_token_revoked','allowed',gen_random_uuid()::text,'{}'::jsonb,'succeeded')")
            .bind(auth.tenant_id).bind(auth.user_id.to_string()).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    Ok(())
}
pub async fn resolve(
    pool: &PgPool,
    token: &str,
    allow_dev: bool,
) -> Result<Option<AuthContext>, InfraError> {
    Ok(resolve_scoped(pool, token, allow_dev)
        .await?
        .map(|(auth, _)| auth))
}
pub async fn resolve_scoped(
    pool: &PgPool,
    token: &str,
    allow_dev: bool,
) -> Result<Option<(AuthContext, bool)>, InfraError> {
    if !token.starts_with("nite_mcp_") || token.len() != 52 {
        return Ok(None);
    }
    let row = sqlx::query(
        "SELECT c.id, c.scope, u.id AS user_id, u.email, u.display_name, t.id AS tenant_id,
         t.slug AS tenant_slug,t.name AS tenant_name
         FROM mcp_read_tokens c
         JOIN users u ON u.id=c.user_id AND u.status='active'
         JOIN tenants t ON t.id=c.tenant_id AND t.status='active'
         JOIN tenant_memberships m ON m.tenant_id=t.id AND m.user_id=u.id
         WHERE c.token_hash=$1 AND c.expires_at>NOW()
         AND ($2 OR u.issuer<>'nightly-dev-local')",
    )
    .bind(hash_session_token(token))
    .bind(allow_dev)
    .fetch_optional(pool)
    .await?;
    // Deliberately downscope even admins to their owned/member projects.
    Ok(row.map(|r| {
        (
            AuthContext {
                user_id: r.get("user_id"),
                email: r.get("email"),
                display_name: r.get("display_name"),
                tenant_id: r.get("tenant_id"),
                tenant_slug: r.get("tenant_slug"),
                tenant_name: r.get("tenant_name"),
                role: Role::User,
                session_id: r.get("id"),
                csrf_token: String::new(),
            },
            r.get::<String, _>("scope") == "propose",
        )
    }))
}
