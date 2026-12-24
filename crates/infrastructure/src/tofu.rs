use std::path::{Path, PathBuf};

use nightly_observability::redact_secrets;
use secrecy::ExposeSecret;
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use tokio::process::Command;
use uuid::Uuid;

use crate::error::InfraError;
use crate::proxmox_lifecycle::ProxmoxProvisionClient;

#[derive(Debug, Clone)]
pub struct OpenTofuConfig {
    pub tofu_bin: PathBuf,
    pub work_dir: PathBuf,
    pub modules_dir: PathBuf,
    pub state_backend: String,
    pub pg_conn_str: String,
    pub pg_schema_name: String,
    pub s3_endpoint: Option<String>,
    pub s3_bucket: Option<String>,
    pub s3_region: String,
    pub s3_access_key: Option<String>,
    pub s3_secret_key: Option<String>,
}

impl OpenTofuConfig {
    pub fn resolved_bin(&self) -> PathBuf {
        if self.tofu_bin.exists() {
            std::fs::canonicalize(&self.tofu_bin).unwrap_or_else(|_| self.tofu_bin.clone())
        } else {
            self.tofu_bin.clone()
        }
    }

    pub fn is_bin_available(&self) -> bool {
        if self.tofu_bin.exists() {
            return true;
        }
        std::process::Command::new(&self.tofu_bin)
            .arg("version")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TofuResourceSpec {
    pub resource_id: Uuid,
    pub tenant_id: Uuid,
    pub project_id: Uuid,
    pub resource_type: String,
    pub workspace: String,
    pub vmid: i32,
    pub hostname: String,
    pub node: String,
    pub template: String,
    pub os_type: String,
    pub storage_pool: String,
    pub bridge: String,
    pub ipv4_cidr: String,
    pub cpu_cores: i32,
    pub memory_mib: i64,
    pub storage_gib: i64,
}

#[derive(Clone)]
pub struct OpenTofuRunner {
    config: OpenTofuConfig,
}

impl OpenTofuRunner {
    pub fn new(config: OpenTofuConfig) -> Self {
        Self { config }
    }

    pub fn config(&self) -> &OpenTofuConfig {
        &self.config
    }

    pub fn is_bin_available(&self) -> bool {
        self.config.is_bin_available()
    }

    fn resource_dir(&self, resource_id: Uuid) -> PathBuf {
        self.config.work_dir.join(resource_id.to_string())
    }

    fn canonical_module_path(&self, resource_type: &str) -> Result<String, InfraError> {
        let sub = match resource_type {
            "lxc" => "lxc",
            "vm" | "qemu" => "vm",
            other => {
                return Err(InfraError::Config(format!(
                    "módulo OpenTofu não suportado: {other}"
                )));
            }
        };
        let path = self.config.modules_dir.join(sub);
        let canonical = std::fs::canonicalize(&path).map_err(|err| {
            InfraError::Config(format!(
                "módulo OpenTofu '{}' não encontrado: {err}",
                path.display()
            ))
        })?;
        // Strip Windows extended-length prefix (\\?\) and normalize slashes for HCL
        let normalized = canonical
            .to_string_lossy()
            .trim_start_matches(r"\\?\")
            .replace('\\', "/");
        Ok(normalized)
    }

    pub fn materialize_workspace(&self, spec: &TofuResourceSpec) -> Result<PathBuf, InfraError> {
        let dir = self.resource_dir(spec.resource_id);
        std::fs::create_dir_all(&dir).map_err(|e| {
            InfraError::Config(format!(
                "falha criando diretório OpenTofu '{}': {e}",
                dir.display()
            ))
        })?;

        let module_source = self.canonical_module_path(&spec.resource_type)?;

        let backend_hcl = if self.config.state_backend.eq_ignore_ascii_case("s3") {
            let bucket = self
                .config
                .s3_bucket
                .as_deref()
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    InfraError::Config(
                        "S3_BUCKET obrigatório quando TOFU_STATE_BACKEND=s3".to_string(),
                    )
                })?;
            let state_key = format!(
                "environments/{}/{}/{}/terraform.tfstate",
                spec.tenant_id, spec.project_id, spec.resource_id
            );
            format!(
                r#"terraform {{
  backend "s3" {{
    bucket                      = "{bucket}"
    key                         = "{state_key}"
    region                      = "{region}"
    use_lockfile                = true
    skip_credentials_validation = true
    skip_metadata_api_check     = true
    skip_region_validation      = true
    use_path_style              = true
  }}
}}
"#,
                region = self.config.s3_region
            )
        } else {
            format!(
                r#"terraform {{
  backend "pg" {{
    schema_name = "{schema}"
  }}
}}
"#,
                schema = self.config.pg_schema_name
            )
        };

        let main_hcl = if spec.resource_type == "lxc" {
            format!(
                r#"provider "proxmox" {{}}

module "resource" {{
  source         = "{module_source}"
  node_name      = var.node_name
  vmid           = var.vmid
  hostname       = var.hostname
  description    = var.description
  template_volid = var.template_volid
  os_type        = var.os_type
  datastore_id   = var.datastore_id
  storage_gib    = var.storage_gib
  cpu_cores      = var.cpu_cores
  memory_mib     = var.memory_mib
  bridge         = var.bridge
  ipv4_cidr      = var.ipv4_cidr
  started        = true
}}

variable "node_name" {{ type = string }}
variable "vmid" {{ type = number }}
variable "hostname" {{ type = string }}
variable "description" {{ type = string }}
variable "template_volid" {{ type = string }}
variable "os_type" {{ type = string }}
variable "datastore_id" {{ type = string }}
variable "storage_gib" {{ type = number }}
variable "cpu_cores" {{ type = number }}
variable "memory_mib" {{ type = number }}
variable "bridge" {{ type = string }}
variable "ipv4_cidr" {{ type = string }}
"#
            )
        } else {
            format!(
                r#"provider "proxmox" {{}}

module "resource" {{
  source       = "{module_source}"
  node_name    = var.node_name
  vmid         = var.vmid
  hostname     = var.hostname
  description  = var.description
  iso_volid    = var.iso_volid
  datastore_id = var.datastore_id
  storage_gib  = var.storage_gib
  cpu_cores    = var.cpu_cores
  memory_mib   = var.memory_mib
  bridge       = var.bridge
  started      = true
}}

variable "node_name" {{ type = string }}
variable "vmid" {{ type = number }}
variable "hostname" {{ type = string }}
variable "description" {{ type = string }}
variable "iso_volid" {{ type = string }}
variable "datastore_id" {{ type = string }}
variable "storage_gib" {{ type = number }}
variable "cpu_cores" {{ type = number }}
variable "memory_mib" {{ type = number }}
variable "bridge" {{ type = string }}
"#
            )
        };

        // Zero secrets are ever written to tfvars JSON!
        let tfvars = if spec.resource_type == "lxc" {
            serde_json::json!({
                "node_name": spec.node,
                "vmid": spec.vmid,
                "hostname": spec.hostname,
                "description": format!("Nightly managed (resource_id={})", spec.resource_id),
                "template_volid": spec.template,
                "os_type": spec.os_type,
                "datastore_id": spec.storage_pool,
                "storage_gib": spec.storage_gib,
                "cpu_cores": spec.cpu_cores,
                "memory_mib": spec.memory_mib,
                "bridge": spec.bridge,
                "ipv4_cidr": spec.ipv4_cidr,
            })
        } else {
            serde_json::json!({
                "node_name": spec.node,
                "vmid": spec.vmid,
                "hostname": spec.hostname,
                "description": format!("Nightly managed (resource_id={})", spec.resource_id),
                "iso_volid": spec.template,
                "datastore_id": spec.storage_pool,
                "storage_gib": spec.storage_gib,
                "cpu_cores": spec.cpu_cores,
                "memory_mib": spec.memory_mib,
                "bridge": spec.bridge,
            })
        };

        std::fs::write(dir.join("backend.tf"), backend_hcl)
            .map_err(|e| InfraError::Config(format!("failed writing backend.tf: {e}")))?;
        std::fs::write(dir.join("main.tf"), main_hcl)
            .map_err(|e| InfraError::Config(format!("failed writing main.tf: {e}")))?;
        std::fs::write(
            dir.join("terraform.tfvars.json"),
            serde_json::to_string_pretty(&tfvars).unwrap_or_else(|_| "{}".to_string()),
        )
        .map_err(|e| InfraError::Config(format!("failed writing terraform.tfvars.json: {e}")))?;

        Ok(dir)
    }

    async fn run_cmd(
        &self,
        dir: &Path,
        args: &[&str],
        endpoint: &str,
        proxmox_api_token: &str,
        insecure: bool,
    ) -> Result<String, InfraError> {
        let mut cmd = Command::new(self.config.resolved_bin());
        cmd.current_dir(dir)
            .args(args)
            .env("TF_IN_AUTOMATION", "1")
            .env("PROXMOX_VE_ENDPOINT", endpoint)
            .env("PROXMOX_VE_API_TOKEN", proxmox_api_token)
            .env(
                "PROXMOX_VE_INSECURE",
                if insecure { "true" } else { "false" },
            );

        if self.config.state_backend.eq_ignore_ascii_case("s3") {
            if let Some(ep) = &self.config.s3_endpoint {
                cmd.env("AWS_ENDPOINT_URL_S3", ep);
            }
            if let Some(ak) = &self.config.s3_access_key {
                cmd.env("AWS_ACCESS_KEY_ID", ak);
            }
            if let Some(sk) = &self.config.s3_secret_key {
                cmd.env("AWS_SECRET_ACCESS_KEY", sk);
            }
        } else {
            cmd.env("PG_CONN_STR", &self.config.pg_conn_str);
        }

        let output = cmd.output().await.map_err(|err| {
            InfraError::Config(format!(
                "falha executando OpenTofu ({:?}): {}",
                args,
                redact_secrets(&err.to_string())
            ))
        })?;

        let combined = format!(
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        let safe_output = redact_secrets(combined.trim());

        if !output.status.success() {
            return Err(InfraError::Config(format!(
                "OpenTofu {:?} falhou (exit {:?}):\n{safe_output}",
                args,
                output.status.code()
            )));
        }

        Ok(safe_output)
    }

    async fn acquire_resource_lock(
        pool: &PgPool,
        resource_id: Uuid,
    ) -> Result<sqlx::Transaction<'_, sqlx::Postgres>, InfraError> {
        let mut tx = pool.begin().await?;
        let key = i64::from_le_bytes(resource_id.as_bytes()[0..8].try_into().unwrap_or([0u8; 8]));
        sqlx::query("SELECT pg_advisory_xact_lock($1)")
            .bind(key)
            .execute(&mut *tx)
            .await?;
        Ok(tx)
    }

    async fn prepare_and_select_workspace(
        &self,
        spec: &TofuResourceSpec,
        endpoint: &str,
        api_token: &str,
        insecure: bool,
    ) -> Result<PathBuf, InfraError> {
        let dir = self.materialize_workspace(spec)?;
        self.run_cmd(
            &dir,
            &["init", "-input=false", "-no-color"],
            endpoint,
            api_token,
            insecure,
        )
        .await?;

        if !self.config.state_backend.eq_ignore_ascii_case("s3") {
            self.run_cmd(
                &dir,
                &["workspace", "select", "-or-create=true", &spec.workspace],
                endpoint,
                api_token,
                insecure,
            )
            .await?;
        }
        Ok(dir)
    }

    pub async fn plan(
        &self,
        pool: &PgPool,
        proxmox: &ProxmoxProvisionClient,
        spec: &TofuResourceSpec,
    ) -> Result<String, InfraError> {
        if !proxmox.is_configured() {
            return Err(InfraError::Config(
                "Token de provisionamento Proxmox ainda não configurado (PROXMOX_PROVISION_TOKEN_ID / PROXMOX_PROVISION_TOKEN_SECRET).".to_string(),
            ));
        }
        let endpoint = proxmox.first_reachable_endpoint().await?;
        let cfg = proxmox.config();
        let api_token = format!(
            "{}={}",
            cfg.token_id.as_deref().unwrap_or_default(),
            cfg.token_secret
                .as_ref()
                .map(|s| s.expose_secret())
                .unwrap_or_default()
        );

        let _lock = Self::acquire_resource_lock(pool, spec.resource_id).await?;
        let dir = self
            .prepare_and_select_workspace(
                spec,
                endpoint.as_str(),
                &api_token,
                cfg.insecure_skip_tls_verify,
            )
            .await?;
        self.run_cmd(
            &dir,
            &["plan", "-input=false", "-no-color"],
            endpoint.as_str(),
            &api_token,
            cfg.insecure_skip_tls_verify,
        )
        .await
    }

    pub async fn apply(
        &self,
        pool: &PgPool,
        proxmox: &ProxmoxProvisionClient,
        spec: &TofuResourceSpec,
    ) -> Result<(String, Option<serde_json::Value>), InfraError> {
        let endpoint = proxmox.first_reachable_endpoint().await?;
        let cfg = proxmox.config();
        let api_token = format!(
            "{}={}",
            cfg.token_id.as_deref().unwrap_or_default(),
            cfg.token_secret
                .as_ref()
                .map(|s| s.expose_secret())
                .unwrap_or_default()
        );

        let _lock = Self::acquire_resource_lock(pool, spec.resource_id).await?;
        let dir = self
            .prepare_and_select_workspace(
                spec,
                endpoint.as_str(),
                &api_token,
                cfg.insecure_skip_tls_verify,
            )
            .await?;
        let output = self
            .run_cmd(
                &dir,
                &["apply", "-input=false", "-auto-approve", "-no-color"],
                endpoint.as_str(),
                &api_token,
                cfg.insecure_skip_tls_verify,
            )
            .await?;

        let state_json = self
            .run_cmd(
                &dir,
                &["state", "pull"],
                endpoint.as_str(),
                &api_token,
                cfg.insecure_skip_tls_verify,
            )
            .await
            .ok()
            .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok());

        Ok((output, state_json))
    }

    pub async fn destroy(
        &self,
        pool: &PgPool,
        proxmox: &ProxmoxProvisionClient,
        spec: &TofuResourceSpec,
    ) -> Result<String, InfraError> {
        let endpoint = proxmox.first_reachable_endpoint().await?;
        let cfg = proxmox.config();
        let api_token = format!(
            "{}={}",
            cfg.token_id.as_deref().unwrap_or_default(),
            cfg.token_secret
                .as_ref()
                .map(|s| s.expose_secret())
                .unwrap_or_default()
        );

        let _lock = Self::acquire_resource_lock(pool, spec.resource_id).await?;
        let dir = self
            .prepare_and_select_workspace(
                spec,
                endpoint.as_str(),
                &api_token,
                cfg.insecure_skip_tls_verify,
            )
            .await?;
        self.run_cmd(
            &dir,
            &["destroy", "-input=false", "-auto-approve", "-no-color"],
            endpoint.as_str(),
            &api_token,
            cfg.insecure_skip_tls_verify,
        )
        .await
    }
}
