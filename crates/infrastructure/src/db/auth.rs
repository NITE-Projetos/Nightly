use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::{DateTime, Duration, Utc};
use nightly_domain::{AuthContext, DomainError, Role};
use rand::RngCore;
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::error::InfraError;

pub fn hash_session_token(raw_token: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(raw_token.as_bytes());
    let digest = hasher.finalize();
    URL_SAFE_NO_PAD.encode(digest)
}

pub fn generate_opaque_token() -> String {
    let mut bytes = [0u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

#[derive(Debug, Clone)]
pub struct OidcAuthStateRecord {
    pub state: String,
    pub nonce: String,
    pub pkce_verifier: String,
    pub redirect_after: Option<String>,
    pub expires_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub struct CreatedSession {
    pub session_id: Uuid,
    pub raw_token: String,
    pub csrf_token: String,
    pub expires_at: DateTime<Utc>,
}

pub async fn store_oidc_state(
    pool: &PgPool,
    state: &str,
    nonce: &str,
    pkce_verifier: &str,
    redirect_after: Option<&str>,
) -> Result<(), InfraError> {
    let expires_at = Utc::now() + Duration::minutes(10);
    sqlx::query(
        r#"
        INSERT INTO oidc_auth_states (state, nonce, pkce_verifier, redirect_after, expires_at)
        VALUES ($1, $2, $3, $4, $5)
        "#,
    )
    .bind(state)
    .bind(nonce)
    .bind(pkce_verifier)
    .bind(redirect_after)
    .bind(expires_at)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn consume_oidc_state(
    pool: &PgPool,
    state: &str,
) -> Result<OidcAuthStateRecord, InfraError> {
    let row = sqlx::query(
        r#"
        DELETE FROM oidc_auth_states
        WHERE state = $1
        RETURNING state, nonce, pkce_verifier, redirect_after, expires_at
        "#,
    )
    .bind(state)
    .fetch_optional(pool)
    .await?
    .ok_or_else(|| DomainError::Unauthorized("invalid or expired oidc state".to_string()))?;

    let expires_at: DateTime<Utc> = row.get("expires_at");
    if expires_at < Utc::now() {
        return Err(DomainError::Unauthorized("oidc state expired".to_string()).into());
    }

    Ok(OidcAuthStateRecord {
        state: row.get("state"),
        nonce: row.get("nonce"),
        pkce_verifier: row.get("pkce_verifier"),
        redirect_after: row.get("redirect_after"),
        expires_at,
    })
}

#[derive(Debug, Clone)]
pub struct UpsertUserParams<'a> {
    pub issuer: &'a str,
    pub subject: &'a str,
    pub email: &'a str,
    pub display_name: &'a str,
    pub default_tenant_id: Uuid,
    pub desired_role_if_new: Role,
    pub force_role: Option<Role>,
}

pub async fn upsert_user_and_nite_membership(
    pool: &PgPool,
    params: UpsertUserParams<'_>,
) -> Result<(Uuid, Role), InfraError> {
    let mut tx = pool.begin().await?;

    let user_row = sqlx::query(
        r#"
        INSERT INTO users (issuer, subject, email, display_name, status)
        VALUES ($1, $2, $3, $4, 'active')
        ON CONFLICT (issuer, subject) DO UPDATE
        SET email = EXCLUDED.email,
            display_name = EXCLUDED.display_name,
            updated_at = NOW()
        RETURNING id
        "#,
    )
    .bind(params.issuer)
    .bind(params.subject)
    .bind(params.email)
    .bind(params.display_name)
    .fetch_one(&mut *tx)
    .await?;

    let user_id: Uuid = user_row.get("id");

    let role_row = if let Some(forced) = params.force_role {
        sqlx::query(
            r#"
            INSERT INTO tenant_memberships (tenant_id, user_id, role)
            VALUES ($1, $2, $3)
            ON CONFLICT (tenant_id, user_id) DO UPDATE SET role = EXCLUDED.role
            RETURNING role
            "#,
        )
        .bind(params.default_tenant_id)
        .bind(user_id)
        .bind(forced.as_str())
        .fetch_one(&mut *tx)
        .await?
    } else {
        sqlx::query(
            r#"
            INSERT INTO tenant_memberships (tenant_id, user_id, role)
            VALUES ($1, $2, $3)
            ON CONFLICT (tenant_id, user_id) DO NOTHING
            "#,
        )
        .bind(params.default_tenant_id)
        .bind(user_id)
        .bind(params.desired_role_if_new.as_str())
        .execute(&mut *tx)
        .await?;

        sqlx::query(
            r#"
            SELECT role FROM tenant_memberships
            WHERE tenant_id = $1 AND user_id = $2
            "#,
        )
        .bind(params.default_tenant_id)
        .bind(user_id)
        .fetch_one(&mut *tx)
        .await?
    };

    tx.commit().await?;

    let role_str: String = role_row.get("role");
    let role = Role::parse(&role_str)
        .ok_or_else(|| DomainError::Internal(format!("invalid role in DB: {role_str}")))?;

    Ok((user_id, role))
}

pub async fn create_session(
    pool: &PgPool,
    user_id: Uuid,
    active_tenant_id: Uuid,
    ttl_hours: i64,
    ip_address: Option<&str>,
    user_agent: Option<&str>,
) -> Result<CreatedSession, InfraError> {
    let raw_token = generate_opaque_token();
    let token_hash = hash_session_token(&raw_token);
    let csrf_token = generate_opaque_token();
    let expires_at = Utc::now() + Duration::hours(ttl_hours);

    let row = sqlx::query(
        r#"
        INSERT INTO sessions (token_hash, user_id, active_tenant_id, csrf_token, ip_address, user_agent, expires_at)
        VALUES ($1, $2, $3, $4, $5, $6, $7)
        RETURNING id
        "#,
    )
    .bind(token_hash)
    .bind(user_id)
    .bind(active_tenant_id)
    .bind(&csrf_token)
    .bind(ip_address)
    .bind(user_agent)
    .bind(expires_at)
    .fetch_one(pool)
    .await?;

    Ok(CreatedSession {
        session_id: row.get("id"),
        raw_token,
        csrf_token,
        expires_at,
    })
}

pub async fn resolve_session(
    pool: &PgPool,
    raw_token: &str,
) -> Result<Option<AuthContext>, InfraError> {
    let token_hash = hash_session_token(raw_token);
    let row = sqlx::query(
        r#"
        SELECT
            s.id AS session_id,
            s.csrf_token,
            s.expires_at,
            u.id AS user_id,
            u.email,
            u.display_name,
            t.id AS tenant_id,
            t.slug AS tenant_slug,
            t.name AS tenant_name,
            m.role
        FROM sessions s
        INNER JOIN users u ON u.id = s.user_id AND u.status = 'active'
        INNER JOIN tenants t ON t.id = s.active_tenant_id AND t.status = 'active'
        INNER JOIN tenant_memberships m ON m.tenant_id = t.id AND m.user_id = u.id
        WHERE s.token_hash = $1 AND s.expires_at > NOW()
        "#,
    )
    .bind(token_hash)
    .fetch_optional(pool)
    .await?;

    let Some(row) = row else {
        return Ok(None);
    };

    let role_str: String = row.get("role");
    let role = Role::parse(&role_str)
        .ok_or_else(|| DomainError::Internal(format!("invalid role in DB: {role_str}")))?;

    Ok(Some(AuthContext {
        user_id: row.get("user_id"),
        email: row.get("email"),
        display_name: row.get("display_name"),
        tenant_id: row.get("tenant_id"),
        tenant_slug: row.get("tenant_slug"),
        tenant_name: row.get("tenant_name"),
        role,
        session_id: row.get("session_id"),
        csrf_token: row.get("csrf_token"),
    }))
}

pub async fn ensure_bootstrap_admin_role(
    pool: &PgPool,
    tenant_id: Uuid,
    bootstrap_admin_email: &str,
) -> Result<u64, InfraError> {
    let trimmed = bootstrap_admin_email.trim();
    if trimmed.is_empty() {
        return Ok(0);
    }
    let res = sqlx::query(
        r#"
        INSERT INTO tenant_memberships (tenant_id, user_id, role)
        SELECT $1, u.id, 'platform_admin'
        FROM users u
        WHERE LOWER(u.email) = LOWER($2)
        ON CONFLICT (tenant_id, user_id) DO UPDATE
        SET role = 'platform_admin'
        WHERE tenant_memberships.role <> 'platform_admin'
        "#,
    )
    .bind(tenant_id)
    .bind(trimmed)
    .execute(pool)
    .await?;
    Ok(res.rows_affected())
}

pub async fn delete_session(pool: &PgPool, raw_token: &str) -> Result<(), InfraError> {
    let token_hash = hash_session_token(raw_token);
    sqlx::query("DELETE FROM sessions WHERE token_hash = $1")
        .bind(token_hash)
        .execute(pool)
        .await?;
    Ok(())
}
