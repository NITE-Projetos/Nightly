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
    pub ssh_public_key: Option<String>,
    pub ssh_username: Option<String>,
    pub cpu_cores: i32,
    pub memory_mib: i64,
    pub storage_gib: i64,
}

pub fn state_has_managed_resources(state: &serde_json::Value) -> bool {
    state
        .get("resources")
        .and_then(|v| v.as_array())
        .is_some_and(|resources| {
            resources.iter().any(|res| match res.get("instances") {
                Some(serde_json::Value::Array(instances)) => !instances.is_empty(),
                Some(_) => false,
                None => true,
            })
        })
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
  required_version = ">= 1.8.0"

  required_providers {{
    proxmox = {{
      source  = "bpg/proxmox"
      version = "~> 0.127.0"
    }}
  }}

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
  required_version = ">= 1.8.0"

  required_providers {{
    proxmox = {{
      source  = "bpg/proxmox"
      version = "~> 0.127.0"
    }}
  }}

  backend "pg" {{
    schema_name = "{schema}"
  }}
}}
"#,
                schema = self.config.pg_schema_name
            )
        };

        let vm_template_id = if spec.resource_type == "vm" {
            spec.template
                .strip_prefix("vm-template:")
                .map(|raw| {
                    raw.parse::<i32>()
                        .ok()
                        .filter(|id| *id > 0)
                        .ok_or_else(|| InfraError::Config("VMID do template de VM inválido".into()))
                })
                .transpose()?
                .unwrap_or_default()
        } else {
            0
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
  bridge               = var.bridge
  ipv4_cidr            = var.ipv4_cidr
  ssh_public_key       = var.ssh_public_key
  root_unlock_password = var.root_unlock_password
  started              = true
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
variable "ssh_public_key" {{
  type    = string
  default = ""
}}
variable "root_unlock_password" {{
  type      = string
  default   = ""
  sensitive = true
}}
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
  template_vmid = var.template_vmid
  ssh_public_key = var.ssh_public_key
  ssh_username = var.ssh_username
  ipv4_cidr = var.ipv4_cidr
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
variable "template_vmid" {{ type = number }}
variable "ssh_public_key" {{ type = string }}
variable "ssh_username" {{ type = string }}
variable "ipv4_cidr" {{ type = string }}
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
                "ssh_public_key": spec.ssh_public_key.as_deref().unwrap_or_default(),
            })
        } else {
            serde_json::json!({
                "node_name": spec.node,
                "vmid": spec.vmid,
                "hostname": spec.hostname,
                "description": format!("Nightly managed (resource_id={})", spec.resource_id),
                "iso_volid": if vm_template_id > 0 { "" } else { spec.template.as_str() },
                "template_vmid": vm_template_id,
                "ssh_public_key": spec.ssh_public_key.as_deref().unwrap_or_default(),
                "ssh_username": spec.ssh_username.as_deref().unwrap_or_default(),
                "ipv4_cidr": spec.ipv4_cidr,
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
        root_unlock_password: Option<&str>,
    ) -> Result<String, InfraError> {
        let plugin_cache = self.config.work_dir.join(".plugin-cache");
        std::fs::create_dir_all(&plugin_cache).map_err(|err| {
            InfraError::Config(format!(
                "falha criando cache de plugins OpenTofu '{}': {err}",
                plugin_cache.display()
            ))
        })?;
        let plugin_cache = std::fs::canonicalize(&plugin_cache).map_err(|err| {
            InfraError::Config(format!(
                "falha resolvendo caminho do cache de plugins OpenTofu '{}': {err}",
                plugin_cache.display()
            ))
        })?;
        let mut cmd = Command::new(self.config.resolved_bin());
        cmd.current_dir(dir)
            .args(args)
            .env("TF_IN_AUTOMATION", "1")
            .env("TF_PLUGIN_CACHE_DIR", &plugin_cache)
            .env("TF_PLUGIN_CACHE_MAY_BREAK_DEPENDENCY_LOCK_FILE", "true")
            .env("PROXMOX_VE_ENDPOINT", endpoint)
            .env("PROXMOX_VE_API_TOKEN", proxmox_api_token)
            .env(
                "PROXMOX_VE_INSECURE",
                if insecure { "true" } else { "false" },
            );
        if let Some(pw) = root_unlock_password {
            cmd.env("TF_VAR_root_unlock_password", pw);
        }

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
            None,
        )
        .await?;

        if !self.config.state_backend.eq_ignore_ascii_case("s3") {
            self.run_cmd(
                &dir,
                &["workspace", "select", "-or-create=true", &spec.workspace],
                endpoint,
                api_token,
                insecure,
                None,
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
        plan_task_id: Uuid,
    ) -> Result<String, InfraError> {
        self.generate_plan(pool, proxmox, spec, plan_task_id, false)
            .await
    }

    pub async fn plan_destroy(
        &self,
        pool: &PgPool,
        proxmox: &ProxmoxProvisionClient,
        spec: &TofuResourceSpec,
        plan_task_id: Uuid,
    ) -> Result<String, InfraError> {
        self.generate_plan(pool, proxmox, spec, plan_task_id, true)
            .await
    }

    async fn generate_plan(
        &self,
        pool: &PgPool,
        proxmox: &ProxmoxProvisionClient,
        spec: &TofuResourceSpec,
        plan_task_id: Uuid,
        destroy: bool,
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
        let plan_file = format!("plan-{plan_task_id}.tfplan");
        if dir.join(&plan_file).exists() {
            return Err(InfraError::Config(
                "já existe um arquivo para esta tarefa de plano; solicite um novo plano"
                    .to_string(),
            ));
        }
        let output_arg = format!("-out={plan_file}");
        let args = if destroy {
            vec!["plan", "-destroy", "-input=false", "-no-color", &output_arg]
        } else {
            vec!["plan", "-input=false", "-no-color", &output_arg]
        };
        let unlock_pw = (!destroy
            && spec.resource_type == "lxc"
            && spec
                .ssh_public_key
                .as_deref()
                .is_some_and(|k| !k.trim().is_empty()))
        .then(crate::db::auth::generate_opaque_token);
        self.run_cmd(
            &dir,
            &args,
            endpoint.as_str(),
            &api_token,
            cfg.insecure_skip_tls_verify,
            unlock_pw.as_deref(),
        )
        .await
    }

    pub async fn apply(
        &self,
        pool: &PgPool,
        proxmox: &ProxmoxProvisionClient,
        spec: &TofuResourceSpec,
        plan_task_id: Uuid,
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
        let plan_file = format!("plan-{plan_task_id}.tfplan");
        if !dir.join(&plan_file).is_file() {
            return Err(InfraError::Config(
                "plano OpenTofu aprovado não encontrado; gere um novo plan antes de aprovar"
                    .to_string(),
            ));
        }
        let output = self
            .run_cmd(
                &dir,
                &["apply", "-input=false", "-no-color", &plan_file],
                endpoint.as_str(),
                &api_token,
                cfg.insecure_skip_tls_verify,
                None,
            )
            .await?;

        let state_json = self
            .run_cmd(
                &dir,
                &["state", "pull"],
                endpoint.as_str(),
                &api_token,
                cfg.insecure_skip_tls_verify,
                None,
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
        plan_task_id: Uuid,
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
        let plan_file = format!("plan-{plan_task_id}.tfplan");
        if !dir.join(&plan_file).is_file() {
            return Err(InfraError::Config(
                "plano OpenTofu aprovado não encontrado; gere um novo plan antes de aprovar"
                    .to_string(),
            ));
        }
        let output = self
            .run_cmd(
                &dir,
                &["apply", "-input=false", "-no-color", &plan_file],
                endpoint.as_str(),
                &api_token,
                cfg.insecure_skip_tls_verify,
                None,
            )
            .await?;
        let state_json = self
            .run_cmd(
                &dir,
                &["state", "pull"],
                endpoint.as_str(),
                &api_token,
                cfg.insecure_skip_tls_verify,
                None,
            )
            .await
            .ok()
            .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok());

        Ok((output, state_json))
    }

    pub async fn pull_state(
        &self,
        pool: &PgPool,
        proxmox: &ProxmoxProvisionClient,
        spec: &TofuResourceSpec,
    ) -> Result<Option<serde_json::Value>, InfraError> {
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
        let raw = self
            .run_cmd(
                &dir,
                &["state", "pull"],
                endpoint.as_str(),
                &api_token,
                cfg.insecure_skip_tls_verify,
                None,
            )
            .await?;
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }
        let parsed: serde_json::Value = serde_json::from_str(trimmed).map_err(|err| {
            InfraError::Config(format!("estado OpenTofu inválido retornado: {err}"))
        })?;
        Ok(Some(parsed))
    }

    pub async fn import_existing(
        &self,
        pool: &PgPool,
        proxmox: &ProxmoxProvisionClient,
        spec: &TofuResourceSpec,
    ) -> Result<Option<serde_json::Value>, InfraError> {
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
        let address = match spec.resource_type.as_str() {
            "lxc" => "module.resource.proxmox_virtual_environment_container.this",
            "vm" | "qemu" => "module.resource.proxmox_virtual_environment_vm.this",
            other => {
                return Err(InfraError::Config(format!(
                    "módulo OpenTofu não suportado para importação: {other}"
                )));
            }
        };
        let import_id = format!("{}/{}", spec.node, spec.vmid);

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
            &["import", "-input=false", "-no-color", address, &import_id],
            endpoint.as_str(),
            &api_token,
            cfg.insecure_skip_tls_verify,
            None,
        )
        .await?;
        let raw = self
            .run_cmd(
                &dir,
                &["state", "pull"],
                endpoint.as_str(),
                &api_token,
                cfg.insecure_skip_tls_verify,
                None,
            )
            .await?;
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }
        let parsed: serde_json::Value = serde_json::from_str(trimmed).map_err(|err| {
            InfraError::Config(format!("estado OpenTofu inválido após import: {err}"))
        })?;
        Ok(Some(parsed))
    }

    pub async fn refresh_state(
        &self,
        pool: &PgPool,
        proxmox: &ProxmoxProvisionClient,
        spec: &TofuResourceSpec,
    ) -> Result<Option<serde_json::Value>, InfraError> {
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
            &[
                "apply",
                "-refresh-only",
                "-auto-approve",
                "-input=false",
                "-no-color",
            ],
            endpoint.as_str(),
            &api_token,
            cfg.insecure_skip_tls_verify,
            None,
        )
        .await?;
        let raw = self
            .run_cmd(
                &dir,
                &["state", "pull"],
                endpoint.as_str(),
                &api_token,
                cfg.insecure_skip_tls_verify,
                None,
            )
            .await?;
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }
        let parsed: serde_json::Value = serde_json::from_str(trimmed).map_err(|err| {
            InfraError::Config(format!("estado OpenTofu inválido após refresh: {err}"))
        })?;
        Ok(Some(parsed))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn materialized_lxc_workspace_initializes_and_validates_with_tofu() {
        let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let repo_root = manifest_dir
            .join("..")
            .join("..")
            .canonicalize()
            .expect("repo root");
        let tofu_bin = repo_root.join(".dev").join("bin").join("tofu.exe");
        let modules_dir = repo_root.join("infra").join("tofu").join("modules");
        if !tofu_bin.exists() {
            eprintln!(
                "Skipping OpenTofu offline validation test: {} not present",
                tofu_bin.display()
            );
            return;
        }

        let work_dir = std::env::temp_dir().join(format!("nightly-tofu-test-{}", Uuid::new_v4()));
        let runner = OpenTofuRunner::new(OpenTofuConfig {
            tofu_bin: tofu_bin.clone(),
            work_dir: work_dir.clone(),
            modules_dir,
            state_backend: "pg".to_string(),
            pg_conn_str: String::new(),
            pg_schema_name: "nightly_tofu_state".to_string(),
            s3_endpoint: None,
            s3_bucket: None,
            s3_region: "us-east-1".to_string(),
            s3_access_key: None,
            s3_secret_key: None,
        });

        let spec = TofuResourceSpec {
            resource_id: Uuid::new_v4(),
            tenant_id: Uuid::new_v4(),
            project_id: Uuid::new_v4(),
            resource_type: "lxc".to_string(),
            workspace: "test-ws".to_string(),
            vmid: 299,
            hostname: "alpine-test".to_string(),
            node: "datacenter01".to_string(),
            template: "local:vztmpl/alpine-3.24-default_20261105_amd64.tar.xz".to_string(),
            os_type: "alpine".to_string(),
            storage_pool: "local-zfs".to_string(),
            bridge: "vmbr0".to_string(),
            ipv4_cidr: "dhcp".to_string(),
            ssh_public_key: Some("ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAITest test@nite".to_string()),
            ssh_username: None,
            cpu_cores: 1,
            memory_mib: 512,
            storage_gib: 8,
        };

        let dir = runner
            .materialize_workspace(&spec)
            .expect("materialize LXC workspace");

        let backend_tf = std::fs::read_to_string(dir.join("backend.tf")).expect("read backend.tf");
        assert!(
            backend_tf.contains(r#"source  = "bpg/proxmox""#),
            "backend.tf must declare bpg/proxmox required_providers"
        );
        let main_tf = std::fs::read_to_string(dir.join("main.tf")).expect("read main.tf");
        assert!(
            main_tf.contains("root_unlock_password") && main_tf.contains("sensitive = true"),
            "main.tf must declare sensitive root_unlock_password variable"
        );
        let tfvars_json = std::fs::read_to_string(dir.join("terraform.tfvars.json"))
            .expect("read terraform.tfvars.json");
        assert!(
            !tfvars_json.contains("root_unlock_password"),
            "terraform.tfvars.json must never store root_unlock_password on disk"
        );

        let plugin_cache = work_dir.join(".plugin-cache");
        std::fs::create_dir_all(&plugin_cache).expect("create plugin cache");
        let local_provider_mirror = repo_root
            .join(".dev")
            .join("tofu-workspaces")
            .join(".plugin-cache");
        let provider_arg = format!("-plugin-dir={}", local_provider_mirror.display());
        let mut init_args = vec!["init", "-backend=false", "-input=false", "-no-color"];
        if local_provider_mirror.exists() {
            init_args.push(&provider_arg);
        }

        let init = std::process::Command::new(&tofu_bin)
            .current_dir(&dir)
            .args(&init_args)
            .env("TF_IN_AUTOMATION", "1")
            .env("TF_PLUGIN_CACHE_DIR", &plugin_cache)
            .env("TF_PLUGIN_CACHE_MAY_BREAK_DEPENDENCY_LOCK_FILE", "true")
            .output()
            .expect("run tofu init");
        assert!(
            init.status.success(),
            "tofu init -backend=false failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&init.stdout),
            String::from_utf8_lossy(&init.stderr)
        );

        let validate = std::process::Command::new(&tofu_bin)
            .current_dir(&dir)
            .args(["validate", "-no-color"])
            .env("TF_IN_AUTOMATION", "1")
            .output()
            .expect("run tofu validate");
        assert!(
            validate.status.success(),
            "tofu validate failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&validate.stdout),
            String::from_utf8_lossy(&validate.stderr)
        );

        let mut vm_spec = spec;
        vm_spec.resource_id = Uuid::new_v4();
        vm_spec.resource_type = "vm".to_string();
        vm_spec.template = "vm-template:900".to_string();
        vm_spec.ssh_username = Some("debian-template".to_string());
        vm_spec.vmid = 125;
        let vm_dir = runner
            .materialize_workspace(&vm_spec)
            .expect("materialize VM clone");
        let vm_vars: serde_json::Value = serde_json::from_slice(
            &std::fs::read(vm_dir.join("terraform.tfvars.json")).expect("VM tfvars"),
        )
        .expect("parse VM tfvars");
        assert_eq!(vm_vars["template_vmid"], 900);
        assert_eq!(vm_vars["ssh_username"], "debian-template");
        assert_eq!(vm_vars["iso_volid"], "");
        for args in [&init_args[..], &["validate", "-no-color"][..]] {
            let output = std::process::Command::new(&tofu_bin)
                .current_dir(&vm_dir)
                .args(args)
                .env("TF_IN_AUTOMATION", "1")
                .env("TF_PLUGIN_CACHE_DIR", &plugin_cache)
                .env("TF_PLUGIN_CACHE_MAY_BREAK_DEPENDENCY_LOCK_FILE", "true")
                .output()
                .expect("run VM tofu command");
            assert!(
                output.status.success(),
                "VM tofu {args:?} failed:\n{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
        }
        let _ = std::fs::remove_dir_all(&work_dir);
    }
}
