use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use nightly_observability::redact_secrets;
use reqwest::{Certificate, Client, header};
use secrecy::{ExposeSecret, SecretString};
use serde::{Deserialize, Serialize};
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

    pub fn with_token_for_endpoint(
        url: &str,
        token_id: &str,
        token_secret: &str,
        timeout: Duration,
    ) -> Result<Self, InfraError> {
        let parsed = Url::parse(url)
            .map_err(|err| InfraError::Config(format!("invalid proxmox url '{url}': {err}")))?;
        Ok(Self {
            urls: vec![parsed],
            token_id: Some(token_id.to_string()),
            token_secret: Some(SecretString::from(token_secret.to_string())),
            ca_cert_path: None,
            insecure_skip_tls_verify: false,
            timeout,
            app_env: "development".to_string(),
        })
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteGuestState {
    pub cpu_cores: Option<i32>,
    pub memory_mib: Option<i64>,
    pub storage_gib: Option<i64>,
    pub power_state: Option<String>,
    pub lock: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GuestInspection {
    Absent,
    ManagedMatch(RemoteGuestState),
    ForeignGuest,
}

/// Only the minimum identity needed for a human-reviewed external power operation.
/// Never return the full guest config to MCP or store its secrets.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExternalGuestTarget {
    pub vmid: i32,
    pub node: String,
    pub resource_type: String,
    pub name: String,
    pub digest: String,
}

impl ExternalGuestTarget {
    pub fn config_path(node: &str, kind: &str, vmid: i32) -> Result<String, InfraError> {
        if vmid < 100
            || node.is_empty()
            || node.len() > 64
            || !node.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            || !matches!(kind, "vm" | "lxc")
        {
            return Err(
                nightly_domain::DomainError::Validation("alvo Proxmox inválido".into()).into(),
            );
        }
        let pve_kind = if kind == "vm" { "qemu" } else { "lxc" };
        Ok(format!("/api2/json/nodes/{node}/{pve_kind}/{vmid}/config"))
    }

    pub fn validate(&self) -> Result<(), InfraError> {
        Self::config_path(&self.node, &self.resource_type, self.vmid)?;
        if self.name.is_empty()
            || self.digest.len() != 40
            || !self.digest.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err(nightly_domain::DomainError::Conflict(
                "identidade externa indisponível".into(),
            )
            .into());
        }
        Ok(())
    }

    pub fn from_config(
        node: &str,
        kind: &str,
        vmid: i32,
        expected_name: &str,
        config: &serde_json::Value,
    ) -> Result<Self, InfraError> {
        let name_field = if kind == "lxc" { "hostname" } else { "name" };
        if config[name_field].as_str() != Some(expected_name)
            || config
                .get("template")
                .is_some_and(|v| v != 0 && v != false && v != "0")
            || config
                .get("lock")
                .is_some_and(|v| !v.is_null() && v.as_str() != Some(""))
            || config["description"]
                .as_str()
                .is_some_and(|v| v.contains("Nightly managed (resource_id="))
        {
            return Err(nightly_domain::DomainError::Conflict(
                "alvo alterado, bloqueado, template ou gerenciado".into(),
            )
            .into());
        }
        let result = Self {
            vmid,
            node: node.into(),
            resource_type: kind.into(),
            name: expected_name.into(),
            digest: config["digest"].as_str().unwrap_or_default().into(),
        };
        result.validate()?;
        Ok(result)
    }
}

#[cfg(test)]
mod external_target_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn external_identity_is_strict_and_does_not_store_raw_config() {
        let config = json!({"name":"lab","digest":"a".repeat(40),"cipassword":"ignored"});
        let target = ExternalGuestTarget::from_config("node-1", "vm", 200, "lab", &config).unwrap();
        assert_eq!(
            ExternalGuestTarget::config_path("node-1", "vm", 200).unwrap(),
            "/api2/json/nodes/node-1/qemu/200/config"
        );
        assert!(
            !serde_json::to_string(&target)
                .unwrap()
                .contains("cipassword")
        );
        assert!(ExternalGuestTarget::from_config("node-1", "vm", 200, "wrong", &config).is_err());
        assert!(ExternalGuestTarget::config_path("../node", "vm", 200).is_err());
        assert!(ExternalGuestTarget::config_path("node", "../../config", 200).is_err());
        for (key, value) in [
            ("template", json!(1)),
            ("lock", json!("backup")),
            ("description", json!("Nightly managed (resource_id=old)")),
            ("digest", json!("")),
        ] {
            let mut altered = config.clone();
            altered[key] = value;
            assert!(
                ExternalGuestTarget::from_config("node-1", "vm", 200, "lab", &altered).is_err(),
                "{key}"
            );
        }
        assert!(
            ExternalGuestTarget::from_config(
                "node-1",
                "lxc",
                201,
                "lab",
                &json!({"hostname":"lab","digest":"b".repeat(40)})
            )
            .is_ok()
        );
    }
}

fn parse_pve_disk_gib(spec: &str) -> Option<i64> {
    let raw_size = spec
        .split(',')
        .find_map(|part| part.trim().strip_prefix("size="))?
        .trim();
    if raw_size.is_empty() {
        return None;
    }
    let last = raw_size.chars().last()?;
    if last.is_ascii_alphabetic() {
        let num: i64 = raw_size[..raw_size.len() - last.len_utf8()]
            .trim()
            .parse()
            .ok()?;
        match last.to_ascii_uppercase() {
            'G' => Some(num),
            'T' => num.checked_mul(1024),
            'M' => Some((num + 1023) / 1024),
            'K' => Some((num + 1_048_575) / 1_048_576),
            _ => None,
        }
    } else {
        raw_size.parse::<i64>().ok()
    }
}

fn description_matches_resource(description: Option<&str>, resource_id: uuid::Uuid) -> bool {
    let expected = format!("Nightly managed (resource_id={resource_id})");
    description.is_some_and(|d| d.trim() == expected || d.lines().any(|l| l.trim() == expected))
}

fn parse_optional_i64(val: &serde_json::Value) -> Option<i64> {
    val.as_i64().or_else(|| val.as_str()?.trim().parse().ok())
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

    /// Recheck the approved clone source immediately before planning or applying.
    pub async fn verify_vm_template(&self, node: &str, vmid: i32) -> Result<(), InfraError> {
        if vmid <= 0
            || node.is_empty()
            || !node.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        {
            return Err(InfraError::Config("template de VM inválido".into()));
        }
        let base = self.first_reachable_endpoint().await?;
        let target = base
            .join(&format!("/api2/json/nodes/{node}/qemu/{vmid}/config"))
            .map_err(|e| InfraError::Config(e.to_string()))?;
        let response = self
            .http
            .get(target)
            .header(header::AUTHORIZATION, self.auth_header()?)
            .send()
            .await?;
        if !response.status().is_success() {
            return Err(InfraError::Config(format!(
                "não foi possível validar o template de VM {vmid} em {node}: HTTP {}",
                response.status()
            )));
        }
        let body: PveData<serde_json::Value> = response.json().await?;
        let is_template = body
            .data
            .get("template")
            .is_some_and(|value| value == 1 || value == true || value == "1");
        if !is_template {
            return Err(InfraError::Config(format!(
                "VMID {vmid} em {node} não é um template de VM"
            )));
        }
        Ok(())
    }

    pub async fn inspect_guest(
        &self,
        resource_id: uuid::Uuid,
        node: &str,
        resource_type: &str,
        vmid: i32,
    ) -> Result<GuestInspection, InfraError> {
        let base = self.first_reachable_endpoint().await?;
        let auth = self.auth_header()?;
        let kind = match resource_type {
            "lxc" => "lxc",
            "vm" | "qemu" => "qemu",
            _ => return Err(InfraError::Config("tipo de recurso inválido".into())),
        };
        let config_path = format!("/api2/json/nodes/{node}/{kind}/{vmid}/config");
        let resp = self
            .http
            .get(
                base.join(&config_path)
                    .map_err(|e| InfraError::Config(e.to_string()))?,
            )
            .header(header::AUTHORIZATION, &auth)
            .send()
            .await?;
        let status = resp.status();
        if status.is_success() {
            let envelope: PveData<serde_json::Value> = resp.json().await?;
            let data = &envelope.data;
            if !description_matches_resource(data["description"].as_str(), resource_id) {
                return Ok(GuestInspection::ForeignGuest);
            }
            let cpu_cores = parse_optional_i64(&data["cores"]).and_then(|v| i32::try_from(v).ok());
            let memory_mib = parse_optional_i64(&data["memory"]);
            let disk_field = if kind == "lxc" { "rootfs" } else { "scsi0" };
            let storage_gib = data[disk_field].as_str().and_then(parse_pve_disk_gib);
            let lock = data["lock"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);

            let power_state = {
                let status_path = format!("/api2/json/nodes/{node}/{kind}/{vmid}/status/current");
                match self
                    .http
                    .get(
                        base.join(&status_path)
                            .map_err(|e| InfraError::Config(e.to_string()))?,
                    )
                    .header(header::AUTHORIZATION, &auth)
                    .send()
                    .await
                {
                    Ok(st_resp) if st_resp.status().is_success() => st_resp
                        .json::<PveData<serde_json::Value>>()
                        .await
                        .ok()
                        .and_then(|env| {
                            env.data["status"]
                                .as_str()
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(str::to_string)
                        }),
                    Ok(st_resp) if st_resp.status() == reqwest::StatusCode::NOT_FOUND => None,
                    Ok(_) | Err(_) => None,
                }
            };

            return Ok(GuestInspection::ManagedMatch(RemoteGuestState {
                cpu_cores,
                memory_mib,
                storage_gib,
                power_state,
                lock,
            }));
        }

        let body = resp.text().await.unwrap_or_default();
        let body_lower = body.to_ascii_lowercase();
        let missing_on_node = status == reqwest::StatusCode::NOT_FOUND
            || (status == reqwest::StatusCode::INTERNAL_SERVER_ERROR
                && (body_lower.contains("does not exist") || body_lower.contains("no such")));
        if !missing_on_node {
            return Err(InfraError::Config(format!(
                "falha ao inspecionar guest {vmid} em {node} (HTTP {status}): {}",
                redact_secrets(&body)
            )));
        }

        let nextid_path = format!("/api2/json/cluster/nextid?vmid={vmid}");
        let nextid_resp = self
            .http
            .get(
                base.join(&nextid_path)
                    .map_err(|e| InfraError::Config(e.to_string()))?,
            )
            .header(header::AUTHORIZATION, &auth)
            .send()
            .await?;
        let nextid_status = nextid_resp.status();
        if nextid_status.is_success() {
            let envelope: PveData<serde_json::Value> = nextid_resp.json().await?;
            let expected = vmid.to_string();
            let available = envelope.data.as_str() == Some(expected.as_str())
                || envelope.data.as_i64() == Some(i64::from(vmid));
            if available {
                return Ok(GuestInspection::Absent);
            }
            return Ok(GuestInspection::ForeignGuest);
        }

        let nextid_body = nextid_resp.text().await.unwrap_or_default();
        let nextid_lower = nextid_body.to_ascii_lowercase();
        if nextid_status == reqwest::StatusCode::BAD_REQUEST
            || (nextid_status == reqwest::StatusCode::INTERNAL_SERVER_ERROR
                && nextid_lower.contains("already exists"))
        {
            return Ok(GuestInspection::ForeignGuest);
        }

        Err(InfraError::Config(format!(
            "falha ao confirmar disponibilidade de VMID {vmid} (HTTP {nextid_status}): {}",
            redact_secrets(&nextid_body)
        )))
    }

    pub async fn verify_guest_identity(
        &self,
        resource_id: uuid::Uuid,
        node: &str,
        resource_type: &str,
        vmid: i32,
        creating: bool,
    ) -> Result<(), InfraError> {
        let base = self.first_reachable_endpoint().await?;
        let kind = match resource_type {
            "lxc" => "lxc",
            "vm" => "qemu",
            _ => return Err(InfraError::Config("tipo de recurso inválido".into())),
        };
        let path = if creating {
            format!("/api2/json/cluster/nextid?vmid={}", vmid)
        } else {
            format!("/api2/json/nodes/{}/{kind}/{}/config", node, vmid)
        };
        let response: PveData<serde_json::Value> = self
            .http
            .get(
                base.join(&path)
                    .map_err(|e| InfraError::Config(e.to_string()))?,
            )
            .header(header::AUTHORIZATION, self.auth_header()?)
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        let expected = vmid.to_string();
        let valid = if creating {
            response.data.as_str() == Some(expected.as_str())
                || response.data.as_i64() == Some(i64::from(vmid))
        } else {
            response.data["description"].as_str().map(str::trim)
                == Some(format!("Nightly managed (resource_id={})", resource_id).as_str())
        };
        if !valid {
            return Err(InfraError::Config(
                "VMID não corresponde ao recurso aprovado".into(),
            ));
        }
        Ok(())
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
        let base = self.first_reachable_endpoint().await?;
        self.guest_power_action_at(base, node, resource_type, vmid, action)
            .await
    }

    /// Re-read the config with the write client immediately before dispatch, on
    /// the same configured endpoint. A changed/reused/migrated VMID fails closed.
    pub async fn external_guest_power_action(
        &self,
        target: &ExternalGuestTarget,
        action: &str,
    ) -> Result<(Url, String), InfraError> {
        target.validate()?;
        let base = self.first_reachable_endpoint().await?;
        let path =
            ExternalGuestTarget::config_path(&target.node, &target.resource_type, target.vmid)?;
        let data: PveData<serde_json::Value> = self
            .http
            .get(
                base.join(&path)
                    .map_err(|e| InfraError::Config(e.to_string()))?,
            )
            .header(header::AUTHORIZATION, self.auth_header()?)
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        let current = ExternalGuestTarget::from_config(
            &target.node,
            &target.resource_type,
            target.vmid,
            &target.name,
            &data.data,
        )?;
        if current.digest != target.digest {
            return Err(nightly_domain::DomainError::Conflict(
                "configuração mudou após a proposta; solicite nova aprovação".into(),
            )
            .into());
        }
        self.guest_power_action_at(
            base,
            &target.node,
            &target.resource_type,
            target.vmid,
            action,
        )
        .await
    }

    async fn guest_power_action_at(
        &self,
        base: Url,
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

    pub async fn wait_for_upid_at(
        &self,
        endpoint: &str,
        node: &str,
        upid: &str,
        timeout: Duration,
    ) -> Result<(), InfraError> {
        let base = Url::parse(endpoint)
            .map_err(|e| InfraError::Config(format!("endpoint Proxmox inválido: {e}")))?;
        self.wait_for_upid(&base, node, upid, timeout).await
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
