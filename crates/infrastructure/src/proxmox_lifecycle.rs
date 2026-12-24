use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use nightly_observability::redact_secrets;
use reqwest::{Certificate, Client, header};
use secrecy::{ExposeSecret, SecretString};
use serde::Deserialize;
use url::Url;

use crate::error::InfraError;

#[derive(Debug, Clone)]
pub struct ProxmoxProvisionConfig {
    pub urls: Vec<Url>,
    pub token_id: Option<String>,
    pub token_secret: Option<SecretString>,
    pub ca_cert_path: Option<PathBuf>,
    pub insecure_skip_tls_verify: bool,
    pub timeout: Duration,
    pub app_env: String,
}

impl ProxmoxProvisionConfig {
    pub fn is_configured(&self) -> bool {
        let id_ok = self
            .token_id
            .as_deref()
            .map(|s| !s.trim().is_empty())
            .unwrap_or(false);
        let secret_ok = self
            .token_secret
            .as_ref()
            .map(|s| !s.expose_secret().trim().is_empty())
            .unwrap_or(false);
        id_ok && secret_ok && !self.urls.is_empty()
    }
}

#[derive(Debug, Deserialize)]
struct PveData<T> {
    data: T,
}

#[derive(Debug, Deserialize)]
struct PveTaskStatus {
    status: String,
    #[serde(default)]
    exitstatus: Option<String>,
}

/// Separate write-capable Proxmox VE client using `PROXMOX_PROVISION_TOKEN_ID` /
/// `PROXMOX_PROVISION_TOKEN_SECRET`. Invoked EXCLUSIVELY by `nightly-worker` after
/// verifying a human-approved row in PostgreSQL `approvals`.
#[derive(Clone)]
pub struct ProxmoxProvisionClient {
    config: Arc<ProxmoxProvisionConfig>,
    http: Client,
}

impl ProxmoxProvisionClient {
    pub fn new(config: ProxmoxProvisionConfig) -> Result<Self, InfraError> {
        if config.insecure_skip_tls_verify && config.app_env.eq_ignore_ascii_case("production") {
            return Err(InfraError::Config(
                "PROXMOX_INSECURE_SKIP_TLS_VERIFY=true is forbidden when APP_ENV=production"
                    .to_string(),
            ));
        }

        let mut builder = Client::builder()
            .timeout(config.timeout)
            .connect_timeout(config.timeout.min(Duration::from_secs(3)))
            .danger_accept_invalid_certs(config.insecure_skip_tls_verify);

        if let Some(ca_path) = &config.ca_cert_path
            && !ca_path.as_os_str().is_empty()
        {
            let bytes = std::fs::read(ca_path).map_err(|err| {
                InfraError::Config(format!(
                    "failed reading PROXMOX_CA_CERT_PATH '{}': {err}",
                    ca_path.display()
                ))
            })?;
            let cert = Certificate::from_pem(&bytes)
                .map_err(|err| InfraError::Config(format!("invalid PEM CA certificate: {err}")))?;
            builder = builder.add_root_certificate(cert);
        }

        Ok(Self {
            config: Arc::new(config),
            http: builder.build()?,
        })
    }

    pub fn is_configured(&self) -> bool {
        self.config.is_configured()
    }

    pub fn config(&self) -> &ProxmoxProvisionConfig {
        &self.config
    }

    fn auth_header(&self) -> Result<String, InfraError> {
        if !self.is_configured() {
            return Err(InfraError::Config(
                "Token de provisionamento Proxmox ainda não configurado (PROXMOX_PROVISION_TOKEN_ID / PROXMOX_PROVISION_TOKEN_SECRET).".to_string(),
            ));
        }
        let id = self.config.token_id.as_deref().unwrap_or_default();
        let secret = self
            .config
            .token_secret
            .as_ref()
            .map(|s| s.expose_secret())
            .unwrap_or_default();
        Ok(format!("PVEAPIToken={id}={secret}"))
    }

    pub async fn first_reachable_endpoint(&self) -> Result<Url, InfraError> {
        let auth = self.auth_header()?;
        let mut errs = Vec::new();
        for base in &self.config.urls {
            let target = base
                .join("/api2/json/version")
                .map_err(|e| InfraError::Config(e.to_string()))?;
            match self
                .http
                .get(target)
                .header(header::AUTHORIZATION, &auth)
                .send()
                .await
            {
                Ok(resp) if resp.status().is_success() => return Ok(base.clone()),
                Ok(resp) => errs.push(format!("{base}: HTTP {}", resp.status())),
                Err(err) => errs.push(format!("{base}: {}", redact_secrets(&err.to_string()))),
            }
        }
        Err(InfraError::Config(format!(
            "nenhum endpoint Proxmox respondeu ao token de provisionamento: {}",
            errs.join(" | ")
        )))
    }

    /// Runs a Day-2 power operation (`start`, `shutdown`, or `reboot`) and returns
    /// `(active_endpoint, upid)`.
    pub async fn guest_power_action(
        &self,
        node: &str,
        resource_type: &str,
        vmid: i32,
        action: &str,
    ) -> Result<(Url, String), InfraError> {
        let pve_kind = match resource_type {
            "vm" | "qemu" => "qemu",
            "lxc" => "lxc",
            other => {
                return Err(InfraError::Config(format!(
                    "tipo de recurso inválido para power action: {other}"
                )));
            }
        };
        let pve_action = match action {
            "start" | "start_resource" => "start",
            "shutdown" | "shutdown_resource" => "shutdown",
            "restart" | "reboot" | "restart_resource" => "reboot",
            other => {
                return Err(InfraError::Config(format!(
                    "ação de energia inválida: {other}"
                )));
            }
        };

        let auth = self.auth_header()?;
        let base = self.first_reachable_endpoint().await?;
        let path = format!("/api2/json/nodes/{node}/{pve_kind}/{vmid}/status/{pve_action}");
        let target = base
            .join(&path)
            .map_err(|e| InfraError::Config(e.to_string()))?;

        let resp = self
            .http
            .post(target)
            .header(header::AUTHORIZATION, auth)
            .send()
            .await?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(InfraError::Config(format!(
                "Proxmox {pve_action} retornou HTTP {status}: {}",
                redact_secrets(&text)
            )));
        }

        let envelope: PveData<String> = resp.json().await?;
        Ok((base, envelope.data))
    }

    pub async fn wait_for_upid(
        &self,
        base: &Url,
        node: &str,
        upid: &str,
        timeout: Duration,
    ) -> Result<(), InfraError> {
        let auth = self.auth_header()?;
        let encoded_upid =
            url::form_urlencoded::byte_serialize(upid.as_bytes()).collect::<String>();
        let path = format!("/api2/json/nodes/{node}/tasks/{encoded_upid}/status");
        let target = base
            .join(&path)
            .map_err(|e| InfraError::Config(e.to_string()))?;

        let start = Instant::now();
        loop {
            let resp = self
                .http
                .get(target.clone())
                .header(header::AUTHORIZATION, &auth)
                .send()
                .await?
                .error_for_status()?;
            let status: PveData<PveTaskStatus> = resp.json().await?;
            if status.data.status == "stopped" {
                let exit = status.data.exitstatus.unwrap_or_default();
                if exit == "OK" {
                    return Ok(());
                }
                return Err(InfraError::Config(format!(
                    "tarefa Proxmox {upid} finalizou com erro: {exit}"
                )));
            }
            if start.elapsed() > timeout {
                return Err(InfraError::Config(format!(
                    "timeout aguardando tarefa Proxmox {upid}"
                )));
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }
}
