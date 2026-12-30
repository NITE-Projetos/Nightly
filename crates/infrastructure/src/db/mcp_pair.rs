use crate::{
    InfraError,
    db::auth::{generate_opaque_token, hash_session_token},
};
use chrono::{DateTime, Utc};
use nightly_domain::{AuthContext, DomainError, Role};
use sqlx::{PgPool, Row};
use uuid::Uuid;

pub const PREFIX: &str = "nite_pair_";

pub fn cluster_scope(scope: &str) -> bool {
    matches!(scope, "cluster_read" | "cluster_propose")
}

pub fn proposal_scope(scope: &str) -> bool {
    matches!(scope, "propose" | "cluster_propose")
}

pub fn can_access_cluster(auth: &AuthContext) -> bool {
    auth.role == Role::Admin && auth.tenant_slug == "nite"
}

pub fn valid_code(code: &str) -> bool {
    code.len() == 43
        && code
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub struct PairStart {
    pub browser_code: String,
    pub device_code: String,
}

pub struct PairInfo {
    pub client_name: String,
    pub scope: String,
}

pub struct Grant {
    pub id: Uuid,
    pub client_name: String,
    pub scope: String,
    pub expires_at: DateTime<Utc>,
}

pub enum Poll {
    Pending,
    SlowDown,
    Expired,
    Denied,
    Issued {
        token: String,
        expires_at: DateTime<Utc>,
        scope: String,
    },
}

pub async fn start(pool: &PgPool, client: &str, scope: &str) -> Result<PairStart, InfraError> {
    let mut tx = pool.begin().await?;
    // Bound unauthenticated outstanding requests, including concurrent starts.
    sqlx::query("SELECT pg_advisory_xact_lock(1733714067)")
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM mcp_pair_requests WHERE expires_at <= NOW()")
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM mcp_pair_grants WHERE expires_at <= NOW()")
        .execute(&mut *tx)
        .await?;
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM mcp_pair_requests")
        .fetch_one(&mut *tx)
        .await?;
    if count >= 200 {
        return Err(DomainError::Conflict(
            "limite de emparelhamentos pendentes; tente mais tarde".into(),
        )
        .into());
    }
    let browser_code = generate_opaque_token();
    let device_code = generate_opaque_token();
    sqlx::query(
        "INSERT INTO mcp_pair_requests (browser_hash,device_hash,client_name,scope,expires_at)
        VALUES ($1,$2,$3,$4,NOW()+INTERVAL '5 minutes')",
    )
    .bind(hash_session_token(&browser_code))
    .bind(hash_session_token(&device_code))
    .bind(client)
    .bind(scope)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(PairStart {
        browser_code,
        device_code,
    })
}

pub async fn info(pool: &PgPool, code: &str) -> Result<Option<PairInfo>, InfraError> {
    if !valid_code(code) {
        return Ok(None);
    }
    let row = sqlx::query(
        "SELECT client_name,scope FROM mcp_pair_requests WHERE browser_hash=$1
        AND expires_at>NOW() AND approved_at IS NULL",
    )
    .bind(hash_session_token(code))
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|r| PairInfo {
        client_name: r.get("client_name"),
        scope: r.get("scope"),
    }))
}

pub async fn approve(
    pool: &PgPool,
    code: &str,
    auth: &AuthContext,
    allow_proposals: bool,
) -> Result<bool, InfraError> {
    if !valid_code(code) {
        return Ok(false);
    }
    // Bind the request to the actual browser account and live session; identity
    // and scope are never accepted from the anonymous client's request body.
    let changed = sqlx::query(
        "UPDATE mcp_pair_requests r SET user_id=$2,tenant_id=$3,session_id=$4,approved_at=NOW()
        WHERE browser_hash=$1 AND expires_at>NOW() AND approved_at IS NULL
          AND (scope IN ('read','cluster_read') OR $5)
          AND EXISTS (SELECT 1 FROM sessions s JOIN users u ON u.id=s.user_id AND u.status='active'
            JOIN tenants t ON t.id=s.active_tenant_id AND t.status='active'
            JOIN tenant_memberships m ON m.tenant_id=t.id AND m.user_id=u.id
            WHERE s.id=$4 AND s.user_id=$2 AND s.active_tenant_id=$3 AND s.expires_at>NOW()
              AND (r.scope NOT IN ('cluster_read','cluster_propose') OR (m.role='admin' AND t.slug='nite')))",
    )
    .bind(hash_session_token(code))
    .bind(auth.user_id)
    .bind(auth.tenant_id)
    .bind(auth.session_id)
    .bind(allow_proposals)
    .execute(pool)
    .await?;
    Ok(changed.rows_affected() == 1)
}

pub async fn poll(
    pool: &PgPool,
    device_code: &str,
    allow_dev: bool,
    allow_proposals: bool,
) -> Result<Poll, InfraError> {
    if !valid_code(device_code) {
        return Ok(Poll::Expired);
    }
    let mut tx = pool.begin().await?;
    let row = sqlx::query(
        "SELECT id,client_name,scope,user_id,tenant_id,session_id,
        expires_at<=NOW() AS expired,approved_at IS NOT NULL AS approved,
        COALESCE(last_polled_at>NOW()-INTERVAL '2 seconds',false) AS too_soon
        FROM mcp_pair_requests WHERE device_hash=$1 FOR UPDATE",
    )
    .bind(hash_session_token(device_code))
    .fetch_optional(&mut *tx)
    .await?;
    let Some(row) = row else {
        return Ok(Poll::Expired);
    };
    let id: Uuid = row.get("id");
    if row.get::<bool, _>("expired") {
        sqlx::query("DELETE FROM mcp_pair_requests WHERE id=$1")
            .bind(id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        return Ok(Poll::Expired);
    }
    if row.get::<bool, _>("too_soon") {
        return Ok(Poll::SlowDown);
    }
    if !row.get::<bool, _>("approved") {
        sqlx::query("UPDATE mcp_pair_requests SET last_polled_at=NOW() WHERE id=$1")
            .bind(id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        return Ok(Poll::Pending);
    }
    let user: Uuid = row.get("user_id");
    let tenant: Uuid = row.get("tenant_id");
    let session: Uuid = row.get("session_id");
    let scope: String = row.get("scope");
    let client: String = row.get("client_name");
    let active: Option<i32> = sqlx::query_scalar(
        "SELECT 1 FROM sessions s JOIN users u ON u.id=s.user_id AND u.status='active'
        JOIN tenants t ON t.id=s.active_tenant_id AND t.status='active'
        JOIN tenant_memberships m ON m.tenant_id=t.id AND m.user_id=u.id
        WHERE s.id=$1 AND s.user_id=$2 AND s.active_tenant_id=$3 AND s.expires_at>NOW()
          AND ($4 OR u.issuer<>'nightly-dev-local')
          AND (NOT $5 OR (m.role='admin' AND t.slug='nite')) FOR UPDATE OF u,m",
    )
    .bind(session)
    .bind(user)
    .bind(tenant)
    .bind(allow_dev)
    .bind(cluster_scope(&scope))
    .fetch_optional(&mut *tx)
    .await?;
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM mcp_pair_grants WHERE user_id=$1 AND tenant_id=$2 AND expires_at>NOW()")
        .bind(user).bind(tenant).fetch_one(&mut *tx).await?;
    if active.is_none() || (proposal_scope(&scope) && !allow_proposals) || count >= 10 {
        sqlx::query("DELETE FROM mcp_pair_requests WHERE id=$1")
            .bind(id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        return Ok(Poll::Denied);
    }
    let token = format!("{PREFIX}{}", generate_opaque_token());
    let expires_at: DateTime<Utc> = sqlx::query_scalar(
        "INSERT INTO mcp_pair_grants (user_id,tenant_id,client_name,scope,token_hash,expires_at)
        VALUES ($1,$2,$3,$4,$5,NOW()+INTERVAL '7 days') RETURNING expires_at",
    )
    .bind(user)
    .bind(tenant)
    .bind(&client)
    .bind(&scope)
    .bind(hash_session_token(&token))
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query("DELETE FROM mcp_pair_requests WHERE id=$1")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("INSERT INTO audit_events (tenant_id,actor_kind,actor_id,action,policy_decision,correlation_id,payload,outcome)
        VALUES ($1,'user',$2,'mcp_pair_issued','allowed',gen_random_uuid()::text,jsonb_build_object('scope',$3::text,'client_name',$4::text),'succeeded')")
        .bind(tenant).bind(user.to_string()).bind(&scope).bind(&client).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Poll::Issued {
        token,
        expires_at,
        scope,
    })
}

pub async fn list(pool: &PgPool, auth: &AuthContext) -> Result<Vec<Grant>, InfraError> {
    let rows = sqlx::query(
        "SELECT id,client_name,scope,expires_at FROM mcp_pair_grants
        WHERE user_id=$1 AND tenant_id=$2 AND expires_at>NOW() ORDER BY created_at DESC",
    )
    .bind(auth.user_id)
    .bind(auth.tenant_id)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| Grant {
            id: r.get("id"),
            client_name: r.get("client_name"),
            scope: r.get("scope"),
            expires_at: r.get("expires_at"),
        })
        .collect())
}

pub async fn revoke(pool: &PgPool, auth: &AuthContext, id: Uuid) -> Result<bool, InfraError> {
    let mut tx = pool.begin().await?;
    let removed =
        sqlx::query("DELETE FROM mcp_pair_grants WHERE id=$1 AND user_id=$2 AND tenant_id=$3")
            .bind(id)
            .bind(auth.user_id)
            .bind(auth.tenant_id)
            .execute(&mut *tx)
            .await?
            .rows_affected()
            > 0;
    if removed {
        sqlx::query("INSERT INTO audit_events (tenant_id,actor_kind,actor_id,action,policy_decision,correlation_id,payload,outcome)
            VALUES ($1,'user',$2,'mcp_pair_revoked','allowed',$3,'{}'::jsonb,'succeeded')")
            .bind(auth.tenant_id).bind(auth.user_id.to_string()).bind(id.to_string()).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    Ok(removed)
}

pub async fn resolve(
    pool: &PgPool,
    token: &str,
    allow_dev: bool,
) -> Result<Option<(AuthContext, bool)>, InfraError> {
    if !token.strip_prefix(PREFIX).is_some_and(valid_code) {
        return Ok(None);
    }
    let row = sqlx::query(
        "SELECT c.id,c.scope,u.id AS user_id,u.email,u.display_name,t.id AS tenant_id,
        t.slug AS tenant_slug,t.name AS tenant_name
        FROM mcp_pair_grants c JOIN users u ON u.id=c.user_id AND u.status='active'
        JOIN tenants t ON t.id=c.tenant_id AND t.status='active'
        JOIN tenant_memberships m ON m.tenant_id=t.id AND m.user_id=u.id
        WHERE c.token_hash=$1 AND c.expires_at>NOW() AND ($2 OR u.issuer<>'nightly-dev-local')
          AND (c.scope NOT IN ('cluster_read','cluster_propose') OR (m.role='admin' AND t.slug='nite'))",
    )
    .bind(hash_session_token(token))
    .bind(allow_dev)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|r| {
        (
            AuthContext {
                user_id: r.get("user_id"),
                email: r.get("email"),
                display_name: r.get("display_name"),
                tenant_id: r.get("tenant_id"),
                tenant_slug: r.get("tenant_slug"),
                tenant_name: r.get("tenant_name"),
                role: if cluster_scope(&r.get::<String, _>("scope")) {
                    Role::Admin
                } else {
                    Role::User
                },
                session_id: r.get("id"),
                csrf_token: String::new(),
            },
            proposal_scope(&r.get::<String, _>("scope")),
        )
    }))
}
