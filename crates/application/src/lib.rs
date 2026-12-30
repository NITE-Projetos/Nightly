use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result};
use nightly_ai::{AiOrchestrator, providers::AiProvidersConfig};
use nightly_infrastructure::{
    OpenTofuConfig, OpenTofuRunner, ProxmoxConfig, ProxmoxProvisionClient, ProxmoxProvisionConfig,
    ProxmoxReadOnlyClient,
};
use secrecy::SecretString;
use url::Url;
use uuid::Uuid;

#[derive(Debug, Clone)]
pub struct EntraOidcConfig {
    pub tenant_id: String,
    pub client_id: String,
    pub client_secret: Option<SecretString>,
    pub redirect_uri: String,
}

impl EntraOidcConfig {
    pub fn is_configured(&self) -> bool {
        !self.tenant_id.trim().is_empty()
            && !self.client_id.trim().is_empty()
            && !self.redirect_uri.trim().is_empty()
    }
}

#[derive(Debug, Clone)]
pub struct McpOAuthConfig {
    pub issuer: String,
    pub client_id: String,
    pub client_secret: SecretString,
    pub redirect_uri: String,
}
impl McpOAuthConfig {
    pub fn resource(&self) -> String {
        format!("{}/mcp", self.issuer)
    }
    pub fn entra_callback(&self) -> String {
        format!("{}/api/v1/mcp/oauth/entra/callback", self.issuer)
    }
}

#[derive(Debug, Clone)]
pub struct AppConfig {
    pub app_env: String,
    pub api_bind: SocketAddr,
    pub frontend_origin: String,
    pub database_url: String,
    pub json_logs: bool,
    pub dev_auth_bypass: bool,
    pub mcp_enabled: bool,
    pub mcp_public_enabled: bool,
    pub mcp_pairing_enabled: bool,
    pub mcp_proposals_enabled: bool,
    pub mcp_oauth: Option<McpOAuthConfig>,
    pub bootstrap_admin_email: String,
    pub session_ttl_hours: i64,
    pub entra: EntraOidcConfig,
    pub proxmox: ProxmoxConfig,
    pub proxmox_provision: ProxmoxProvisionConfig,
    pub tofu: OpenTofuConfig,
    pub ai: AiProvidersConfig,
}

impl AppConfig {
    pub fn from_env() -> Result<Self> {
        let app_env = env_or("APP_ENV", "development");
        let api_bind: SocketAddr = env_or("API_BIND", "127.0.0.1:3001")
            .parse()
            .context("invalid API_BIND socket address")?;
        let frontend_origin = env_or("FRONTEND_ORIGIN", "http://localhost:3000");
        let database_url = env_or("DATABASE_URL", "postgres://nightly@127.0.0.1:5433/nightly");
        let json_logs = env_bool("JSON_LOGS", false);
        let dev_auth_bypass = env_bool("NIGHTLY_DEV_AUTH_BYPASS", false);
        let bootstrap_admin_email = env_or("BOOTSTRAP_ADMIN_EMAIL", "");
        let valid_bootstrap_email =
            bootstrap_admin_email
                .trim()
                .rsplit_once('@')
                .is_some_and(|(local, domain)| {
                    !local.is_empty()
                        && !local.contains('@')
                        && domain.eq_ignore_ascii_case("unijorge.com.br")
                });
        if !bootstrap_admin_email.is_empty() && !valid_bootstrap_email {
            anyhow::bail!("BOOTSTRAP_ADMIN_EMAIL deve ser uma conta @unijorge.com.br");
        }
        if app_env.eq_ignore_ascii_case("production") && bootstrap_admin_email.is_empty() {
            anyhow::bail!("BOOTSTRAP_ADMIN_EMAIL é obrigatório em production");
        }
        let session_ttl_hours = env_or("SESSION_TTL_HOURS", "24")
            .parse::<i64>()
            .unwrap_or(24)
            .clamp(1, 168);

        let proxmox_urls_raw = env_or(
            "PROXMOX_URLS",
            "https://10.77.0.1:8006,https://10.77.0.2:8006",
        );
        let urls = proxmox_urls_raw
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| Url::parse(s).with_context(|| format!("invalid PROXMOX_URLS entry: {s}")))
            .collect::<Result<Vec<_>>>()?;

        let proxmox_timeout_secs = env_or("PROXMOX_TIMEOUT_SECS", "5")
            .parse::<u64>()
            .unwrap_or(5)
            .clamp(1, 30);
        let ca_cert_path = env_opt("PROXMOX_CA_CERT_PATH").map(PathBuf::from);
        let insecure_skip_tls_verify = env_bool("PROXMOX_INSECURE_SKIP_TLS_VERIFY", true);

        let proxmox = ProxmoxConfig {
            urls: urls.clone(),
            api_token_id: env_opt("PROXMOX_API_TOKEN_ID"),
            api_token_secret: env_opt("PROXMOX_API_TOKEN_SECRET").map(SecretString::from),
            ca_cert_path: ca_cert_path.clone(),
            insecure_skip_tls_verify,
            timeout: Duration::from_secs(proxmox_timeout_secs),
            app_env: app_env.clone(),
        };

        let proxmox_provision = ProxmoxProvisionConfig {
            urls,
            token_id: env_opt("PROXMOX_PROVISION_TOKEN_ID"),
            token_secret: env_opt("PROXMOX_PROVISION_TOKEN_SECRET").map(SecretString::from),
            ca_cert_path,
            insecure_skip_tls_verify,
            timeout: Duration::from_secs(proxmox_timeout_secs.max(15)),
            app_env: app_env.clone(),
        };

        let default_tofu_bin = if PathBuf::from(".dev/bin/tofu.exe").exists() {
            ".dev/bin/tofu.exe"
        } else {
            "tofu"
        };
        let tofu = OpenTofuConfig {
            tofu_bin: PathBuf::from(env_or("TOFU_BIN", default_tofu_bin)),
            work_dir: PathBuf::from(env_or("TOFU_WORK_DIR", ".dev/tofu-workspaces")),
            modules_dir: PathBuf::from(env_or("TOFU_MODULES_DIR", "infra/tofu/modules")),
            state_backend: env_or("TOFU_STATE_BACKEND", "pg"),
            pg_conn_str: database_url.clone(),
            pg_schema_name: env_or("TOFU_PG_SCHEMA", "nightly_tofu_state"),
            s3_endpoint: env_opt("S3_ENDPOINT"),
            s3_bucket: env_opt("S3_BUCKET"),
            s3_region: env_or("S3_REGION", "us-east-1"),
            s3_access_key: env_opt("S3_ACCESS_KEY"),
            s3_secret_key: env_opt("S3_SECRET_KEY"),
        };

        let entra = EntraOidcConfig {
            tenant_id: env_or("ENTRA_TENANT_ID", ""),
            client_id: env_or("ENTRA_CLIENT_ID", ""),
            client_secret: env_opt("ENTRA_CLIENT_SECRET").map(SecretString::from),
            redirect_uri: env_or(
                "ENTRA_REDIRECT_URI",
                "http://localhost:3001/api/v1/auth/oidc/callback",
            ),
        };
        if app_env.eq_ignore_ascii_case("production") && !entra.is_configured() {
            anyhow::bail!(
                "ENTRA_TENANT_ID, ENTRA_CLIENT_ID e ENTRA_REDIRECT_URI são obrigatórios em production"
            );
        }

        let mcp_enabled = env_bool("NIGHTLY_MCP_ENABLED", false);
        let mcp_public_enabled = mcp_enabled && env_bool("NIGHTLY_MCP_PUBLIC_ENABLED", false);
        let mcp_pairing_enabled = mcp_enabled && env_bool("NIGHTLY_MCP_PAIRING_ENABLED", false);
        if mcp_pairing_enabled {
            let origin = Url::parse(&frontend_origin)?;
            anyhow::ensure!(
                origin.scheme() == "https"
                    && origin.host_str().is_some()
                    && origin.path() == "/"
                    && origin.query().is_none()
                    && origin.fragment().is_none()
                    && origin.username().is_empty()
                    && origin.password().is_none(),
                "MCP pairing requires an HTTPS FRONTEND_ORIGIN"
            );
        }
        let mcp_proposals_enabled = mcp_enabled && env_bool("NIGHTLY_MCP_PROPOSALS_ENABLED", false);
        let mcp_oauth = if env_bool("NIGHTLY_MCP_OAUTH_ENABLED", false) {
            anyhow::ensure!(
                mcp_enabled && entra.is_configured() && entra.client_secret.is_some(),
                "MCP OAuth requires MCP and Entra credentials"
            );
            let origin = Url::parse(&frontend_origin)?;
            anyhow::ensure!(
                origin.scheme() == "https"
                    && origin.host_str().is_some()
                    && origin.path() == "/"
                    && origin.query().is_none()
                    && origin.fragment().is_none()
                    && origin.username().is_empty()
                    && origin.password().is_none(),
                "MCP OAuth requires an HTTPS FRONTEND_ORIGIN"
            );
            let client_id =
                env_opt("NIGHTLY_MCP_OAUTH_CLIENT_ID").context("MCP OAuth client ID required")?;
            let secret = env_opt("NIGHTLY_MCP_OAUTH_CLIENT_SECRET")
                .context("MCP OAuth client secret required")?;
            let redirect_uri = env_opt("NIGHTLY_MCP_OAUTH_REDIRECT_URI")
                .context("MCP OAuth client redirect URI required")?;
            let redirect = Url::parse(&redirect_uri)?;
            anyhow::ensure!(
                redirect.scheme() == "https"
                    && redirect.host_str() == Some("chatgpt.com")
                    && redirect.port().is_none()
                    && redirect.username().is_empty()
                    && redirect.password().is_none()
                    && redirect.fragment().is_none()
                    && redirect.query().is_none()
                    && (redirect.path() == "/connector_platform_oauth_redirect"
                        || redirect
                            .path()
                            .strip_prefix("/connector/oauth/")
                            .is_some_and(|s| !s.is_empty() && !s.contains('/'))),
                "MCP OAuth requires the exact ChatGPT callback URI"
            );
            anyhow::ensure!(
                client_id.len() <= 128
                    && client_id
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-._~".contains(&b))
                    && secret.len() >= 32
                    && secret.len() <= 256
                    && secret
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-._~".contains(&b)),
                "MCP OAuth needs a URL-safe client ID and strong client secret (32+ characters)"
            );
            Some(McpOAuthConfig {
                issuer: frontend_origin.trim_end_matches('/').to_owned(),
                client_id,
                client_secret: SecretString::from(secret),
                redirect_uri,
            })
        } else {
            None
        };

        let ai = AiProvidersConfig {
            routing_mode: env_or("AI_ROUTING_MODE", "external-first"),
            ollama_base_url: env_or("OLLAMA_BASE_URL", "http://127.0.0.1:11434"),
            ollama_model: env_or("OLLAMA_MODEL", "llama3.1:8b"),
            gemini_api_key: env_opt("GEMINI_API_KEY").map(SecretString::from),
            gemini_model: env_or("GEMINI_MODEL", "gemini-2.5-flash"),
            openai_api_key: env_opt("OPENAI_API_KEY").map(SecretString::from),
            openai_base_url: env_or("OPENAI_BASE_URL", "https://api.openai.com/v1"),
            openai_model: env_or("OPENAI_MODEL", "gpt-4o-mini"),
            anthropic_api_key: env_opt("ANTHROPIC_API_KEY").map(SecretString::from),
            anthropic_model: env_or("ANTHROPIC_MODEL", "claude-3-5-sonnet-latest"),
        };

        Ok(Self {
            app_env,
            api_bind,
            frontend_origin,
            database_url,
            json_logs,
            dev_auth_bypass,
            mcp_enabled,
            mcp_public_enabled,
            mcp_pairing_enabled,
            mcp_proposals_enabled,
            mcp_oauth,
            bootstrap_admin_email,
            session_ttl_hours,
            entra,
            proxmox,
            proxmox_provision,
            tofu,
            ai,
        })
    }

    pub fn is_production(&self) -> bool {
        self.app_env.eq_ignore_ascii_case("production")
    }

    /// Strict runtime gate for development login bypass: requires APP_ENV=development,
    /// NIGHTLY_DEV_AUTH_BYPASS=true, and loopback bind address.
    pub fn is_dev_login_enabled(&self) -> bool {
        self.app_env.eq_ignore_ascii_case("development")
            && self.dev_auth_bypass
            && self.api_bind.ip().is_loopback()
    }
}

#[derive(Clone)]
pub struct AppState {
    pub config: AppConfig,
    pub pool: sqlx::PgPool,
    pub default_tenant_id: Uuid,
    pub proxmox: ProxmoxReadOnlyClient,
    pub proxmox_provision: ProxmoxProvisionClient,
    pub tofu: OpenTofuRunner,
    pub queue: nightly_queue::ApalisPostgresQueue,
    pub ai: AiOrchestrator,
}

fn env_or(key: &str, default: &str) -> String {
    std::env::var(key)
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| default.to_string())
}

fn env_opt(key: &str) -> Option<String> {
    std::env::var(key).ok().filter(|v| !v.trim().is_empty())
}

fn env_bool(key: &str, default: bool) -> bool {
    match std::env::var(key) {
        Ok(v) => matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        ),
        Err(_) => default,
    }
}
