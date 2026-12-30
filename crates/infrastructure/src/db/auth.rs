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

    // New institutional users receive a small default allowance suitable for
    // one minimal Alpine LXC. Existing administrator-defined limits are retained.
    sqlx::query(
        "INSERT INTO quota_policies (scope_type, scope_id, tenant_id, max_cpu_cores, max_memory_mib, max_storage_gib, max_vms, max_lxcs, max_applications, explicit_override, is_placeholder, note) VALUES ('user',$1,$2,1,512,4,0,1,0,FALSE,FALSE,'Cota inicial para um LXC Alpine mínimo') ON CONFLICT (scope_type, scope_id) DO NOTHING",
    ).bind(user_id).bind(params.default_tenant_id).execute(&mut *tx).await?;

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
    allow_dev_sessions: bool,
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
          AND ($2 OR u.issuer <> 'nightly-dev-local')
        "#,
    )
    .bind(token_hash)
    .bind(allow_dev_sessions)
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
        SELECT $1, u.id, 'admin'
        FROM users u
        WHERE LOWER(u.email) = LOWER($2)
          AND u.issuer <> 'nightly-dev-local'
        ON CONFLICT (tenant_id, user_id) DO UPDATE
        SET role = 'admin'
        WHERE tenant_memberships.role <> 'admin'
        "#,
    )
    .bind(tenant_id)
    .bind(trimmed)
    .execute(pool)
    .await?;
    Ok(res.rows_affected())
}

#[derive(Debug, Clone)]
pub struct TenantUserRow {
    pub id: Uuid,
    pub email: String,
    pub display_name: String,
    pub status: String,
    pub role: Role,
    pub created_at: DateTime<Utc>,
}

pub async fn list_tenant_users(
    pool: &PgPool,
    tenant_id: Uuid,
) -> Result<Vec<TenantUserRow>, InfraError> {
    let rows = sqlx::query(
        "SELECT u.id, u.email, u.display_name, u.status, m.role, u.created_at \
         FROM tenant_memberships m JOIN users u ON u.id=m.user_id \
         WHERE m.tenant_id=$1 ORDER BY u.display_name, u.email",
    )
    .bind(tenant_id)
    .fetch_all(pool)
    .await?;
    rows.into_iter()
        .map(|row| {
            let role_str: String = row.get("role");
            Ok(TenantUserRow {
                id: row.get("id"),
                email: row.get("email"),
                display_name: row.get("display_name"),
                status: row.get("status"),
                role: Role::parse(&role_str).ok_or_else(|| {
                    DomainError::Internal(format!("invalid role in DB: {role_str}"))
                })?,
                created_at: row.get("created_at"),
            })
        })
        .collect()
}

pub async fn set_tenant_user_role(
    pool: &PgPool,
    tenant_id: Uuid,
    user_id: Uuid,
    new_role: Role,
    bootstrap_admin_email: &str,
    actor_id: Uuid,
) -> Result<TenantUserRow, InfraError> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT id FROM tenants WHERE id=$1 FOR UPDATE")
        .bind(tenant_id)
        .fetch_one(&mut *tx)
        .await?;
    let row = sqlx::query(
        "SELECT u.email, m.role FROM tenant_memberships m \
         JOIN users u ON u.id=m.user_id WHERE m.tenant_id=$1 AND m.user_id=$2 FOR UPDATE OF m",
    )
    .bind(tenant_id)
    .bind(user_id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| DomainError::NotFound("usuário não encontrado no tenant".into()))?;
    let email: String = row.get("email");
    let current_role: String = row.get("role");
    if new_role == Role::User && email.eq_ignore_ascii_case(bootstrap_admin_email) {
        return Err(
            DomainError::Conflict("o administrador inicial não pode ser rebaixado".into()).into(),
        );
    }
    if current_role == Role::Admin.as_str() && new_role == Role::User {
        let admin_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM tenant_memberships m JOIN users u ON u.id=m.user_id
             WHERE m.tenant_id=$1 AND m.role='admin' AND u.status='active'",
        )
        .bind(tenant_id)
        .fetch_one(&mut *tx)
        .await?;
        if admin_count <= 1 {
            return Err(DomainError::Conflict(
                "o último administrador não pode ser rebaixado".into(),
            )
            .into());
        }
    }
    if new_role == Role::User {
        // Never reactivate an old administrative grant on a later promotion.
        sqlx::query("DELETE FROM mcp_pair_grants WHERE tenant_id=$1 AND user_id=$2 AND scope IN ('cluster_read','cluster_propose')")
            .bind(tenant_id).bind(user_id).execute(&mut *tx).await?;
        sqlx::query("DELETE FROM mcp_pair_requests WHERE tenant_id=$1 AND user_id=$2 AND scope IN ('cluster_read','cluster_propose')")
            .bind(tenant_id).bind(user_id).execute(&mut *tx).await?;
    }
    sqlx::query("UPDATE tenant_memberships SET role=$3 WHERE tenant_id=$1 AND user_id=$2")
        .bind(tenant_id)
        .bind(user_id)
        .bind(new_role.as_str())
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "INSERT INTO audit_events (tenant_id,actor_kind,actor_id,action,policy_decision,correlation_id,payload,outcome)
         VALUES ($1,'user',$2,'user_role_updated','allowed',$3,
                 jsonb_build_object('user_id',$4::uuid,'role',$5::text),'succeeded')",
    )
    .bind(tenant_id)
    .bind(actor_id.to_string())
    .bind(user_id.to_string())
    .bind(user_id)
    .bind(new_role.as_str())
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    list_tenant_users(pool, tenant_id)
        .await?
        .into_iter()
        .find(|user| user.id == user_id)
        .ok_or_else(|| DomainError::Internal("usuário atualizado não encontrado".into()).into())
}

pub async fn set_tenant_user_status(
    pool: &PgPool,
    tenant_id: Uuid,
    user_id: Uuid,
    active: bool,
    bootstrap_admin_email: &str,
    actor_id: Uuid,
) -> Result<TenantUserRow, InfraError> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT id FROM tenants WHERE id=$1 FOR UPDATE")
        .bind(tenant_id)
        .fetch_one(&mut *tx)
        .await?;
    let row = sqlx::query(
        "SELECT u.email, u.status, m.role FROM tenant_memberships m JOIN users u ON u.id=m.user_id WHERE m.tenant_id=$1 AND m.user_id=$2 FOR UPDATE OF m, u",
    ).bind(tenant_id).bind(user_id).fetch_optional(&mut *tx).await?
      .ok_or_else(|| DomainError::NotFound("usuário não encontrado no tenant".into()))?;
    let email: String = row.get("email");
    let current_status: String = row.get("status");
    let role: String = row.get("role");
    if !active
        && (role == Role::Admin.as_str() && email.eq_ignore_ascii_case(bootstrap_admin_email))
    {
        return Err(DomainError::Conflict(
            "o administrador inicial não pode ser desativado".into(),
        )
        .into());
    }
    if !active && role == Role::Admin.as_str() && current_status == "active" {
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM tenant_memberships m JOIN users u ON u.id=m.user_id WHERE m.tenant_id=$1 AND m.role='admin' AND u.status='active'",
        ).bind(tenant_id).fetch_one(&mut *tx).await?;
        if count <= 1 {
            return Err(DomainError::Conflict(
                "o último administrador não pode ser desativado".into(),
            )
            .into());
        }
    }
    let status = if active { "active" } else { "disabled" };
    sqlx::query("UPDATE users SET status=$2, updated_at=NOW() WHERE id=$1")
        .bind(user_id)
        .bind(status)
        .execute(&mut *tx)
        .await?;
    if !active {
        sqlx::query("DELETE FROM sessions WHERE user_id=$1")
            .bind(user_id)
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM mcp_read_tokens WHERE user_id=$1")
            .bind(user_id)
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM mcp_oauth_grants WHERE user_id=$1")
            .bind(user_id)
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM mcp_pair_grants WHERE user_id=$1")
            .bind(user_id)
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM mcp_oauth_flows WHERE user_id=$1")
            .bind(user_id)
            .execute(&mut *tx)
            .await?;
    }
    sqlx::query(
        "INSERT INTO audit_events (tenant_id,actor_kind,actor_id,action,policy_decision,correlation_id,payload,outcome) VALUES ($1,'user',$2,'user_status_updated','allowed',$3,jsonb_build_object('user_id',$4::uuid,'status',$5::text),'succeeded')",
    ).bind(tenant_id).bind(actor_id.to_string()).bind(user_id.to_string()).bind(user_id).bind(status).execute(&mut *tx).await?;
    tx.commit().await?;
    list_tenant_users(pool, tenant_id)
        .await?
        .into_iter()
        .find(|u| u.id == user_id)
        .ok_or_else(|| DomainError::Internal("usuário atualizado não encontrado".into()).into())
}

pub async fn delete_session(pool: &PgPool, raw_token: &str) -> Result<(), InfraError> {
    let token_hash = hash_session_token(raw_token);
    sqlx::query("DELETE FROM sessions WHERE token_hash = $1")
        .bind(token_hash)
        .execute(pool)
        .await?;
    Ok(())
}
