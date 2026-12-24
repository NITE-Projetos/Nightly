use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::Utc;
use nightly_domain::{
    ClusterConnectionStatus, ClusterOverview, ProxmoxGuestSummary, ProxmoxNodeSummary,
    ProxmoxStorageSummary,
};
use nightly_observability::redact_secrets;
use reqwest::{Certificate, Client, header};
use secrecy::{ExposeSecret, SecretString};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use tokio::sync::RwLock;
use url::Url;

use crate::error::InfraError;

#[derive(Debug, Clone)]
pub struct ProxmoxConfig {
    pub urls: Vec<Url>,
    pub api_token_id: Option<String>,
    pub api_token_secret: Option<SecretString>,
    pub ca_cert_path: Option<PathBuf>,
    pub insecure_skip_tls_verify: bool,
    pub timeout: Duration,
    pub app_env: String,
}

impl ProxmoxConfig {
    pub fn is_token_configured(&self) -> bool {
        let id_ok = self
            .api_token_id
            .as_deref()
            .map(|s| !s.trim().is_empty())
            .unwrap_or(false);
        let secret_ok = self
            .api_token_secret
            .as_ref()
            .map(|s| !s.expose_secret().trim().is_empty())
            .unwrap_or(false);
        id_ok && secret_ok && !self.urls.is_empty()
    }
}

#[derive(Debug, Deserialize)]
struct PveEnvelope<T> {
    data: T,
}

#[derive(Debug, Deserialize)]
struct PveVersion {
    version: Option<String>,
    release: Option<String>,
}

#[derive(Debug, Deserialize)]
struct PveClusterStatusEntry {
    #[serde(rename = "type")]
    entry_type: String,
    name: String,
    #[serde(default)]
    quorate: Option<i64>,
    #[serde(default)]
    online: Option<i64>,
    #[serde(default)]
    ip: Option<String>,
}

#[derive(Debug, Deserialize)]
struct PveResourceEntry {
    #[serde(rename = "type")]
    entry_type: String,
    #[serde(default)]
    node: Option<String>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    cpu: Option<f64>,
    #[serde(default)]
    maxcpu: Option<i64>,
    #[serde(default)]
    mem: Option<i64>,
    #[serde(default)]
    maxmem: Option<i64>,
    #[serde(default)]
    disk: Option<i64>,
    #[serde(default)]
    maxdisk: Option<i64>,
    #[serde(default)]
    uptime: Option<i64>,
    #[serde(default)]
    vmid: Option<i64>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    storage: Option<String>,
    #[serde(default)]
    plugintype: Option<String>,
}

struct CachedOverview {
    fetched_at: Instant,
    overview: ClusterOverview,
}

/// Strictly Read-Only Proxmox VE API Client.
///
/// SAFETY GUARANTEE (Delivery 1): this type exposes ONLY HTTP `GET` calls against
/// read-only inventory endpoints (`/version`, `/cluster/status`, `/cluster/resources`).
/// No mutating HTTP verb exists on this client.
#[derive(Clone)]
pub struct ProxmoxReadOnlyClient {
    config: Arc<ProxmoxConfig>,
    http: Client,
    cache: Arc<RwLock<Option<CachedOverview>>>,
    cache_ttl: Duration,
}

impl ProxmoxReadOnlyClient {
    pub fn new(config: ProxmoxConfig) -> Result<Self, InfraError> {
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

        let http = builder.build()?;
        Ok(Self {
            config: Arc::new(config),
            http,
            cache: Arc::new(RwLock::new(None)),
            cache_ttl: Duration::from_secs(10),
        })
    }

    pub fn configured_endpoints(&self) -> Vec<String> {
        self.config.urls.iter().map(|u| u.to_string()).collect()
    }

    /// Returns cached cluster overview (10s TTL) or fetches a fresh snapshot.
    pub async fn get_overview(&self) -> ClusterOverview {
        {
            let guard = self.cache.read().await;
            if let Some(cached) = guard.as_ref()
                && cached.fetched_at.elapsed() < self.cache_ttl
            {
                return cached.overview.clone();
            }
        }
        self.refresh().await
    }

    /// Forces a fresh read-only `GET` poll across configured failover endpoints.
    pub async fn refresh(&self) -> ClusterOverview {
        let overview = self.fetch_uncached().await;
        let mut guard = self.cache.write().await;
        *guard = Some(CachedOverview {
            fetched_at: Instant::now(),
            overview: overview.clone(),
        });
        overview
    }

    async fn fetch_uncached(&self) -> ClusterOverview {
        let endpoints = self.configured_endpoints();
        if !self.config.is_token_configured() {
            return ClusterOverview {
                status: ClusterConnectionStatus::Unconfigured,
                read_only_mode: true,
                active_endpoint: None,
                configured_endpoints: endpoints,
                cluster_name: None,
                pve_version: None,
                quorate: None,
                message: Some(
                    "Token somente-leitura PVEAuditor ainda não configurado no .env (PROXMOX_API_TOKEN_ID / PROXMOX_API_TOKEN_SECRET).".to_string(),
                ),
                nodes: vec![
                    ProxmoxNodeSummary {
                        name: "datacenter01".to_string(),
                        ip_hint: Some("10.77.0.1".to_string()),
                        status: "awaiting_token".to_string(),
                        online: false,
                        cpu_usage_pct: None,
                        cpu_cores: None,
                        memory_used_bytes: None,
                        memory_total_bytes: None,
                        uptime_seconds: None,
                    },
                    ProxmoxNodeSummary {
                        name: "datacenter02".to_string(),
                        ip_hint: Some("10.77.0.2".to_string()),
                        status: "awaiting_token".to_string(),
                        online: false,
                        cpu_usage_pct: None,
                        cpu_cores: None,
                        memory_used_bytes: None,
                        memory_total_bytes: None,
                        uptime_seconds: None,
                    },
                    ProxmoxNodeSummary {
                        name: "datacenter03".to_string(),
                        ip_hint: Some("10.77.0.3".to_string()),
                        status: "offline_reported".to_string(),
                        online: false,
                        cpu_usage_pct: None,
                        cpu_cores: None,
                        memory_used_bytes: None,
                        memory_total_bytes: None,
                        uptime_seconds: None,
                    },
                ],
                storages: Vec::new(),
                guests: Vec::new(),
                collected_at: Utc::now(),
            };
        }

        let mut errors = Vec::new();
        for base in &self.config.urls {
            match self.fetch_from_endpoint(base).await {
                Ok(overview) => return overview,
                Err(err) => {
                    let safe_err = redact_secrets(&err.to_string());
                    tracing::warn!(endpoint = %base, error = %safe_err, "Proxmox read-only failover attempt failed");
                    errors.push(format!("{base}: {safe_err}"));
                }
            }
        }

        ClusterOverview {
            status: ClusterConnectionStatus::Degraded,
            read_only_mode: true,
            active_endpoint: None,
            configured_endpoints: endpoints,
            cluster_name: None,
            pve_version: None,
            quorate: None,
            message: Some(format!(
                "Não foi possível consultar a API Proxmox (modo degradado seguro): {}",
                errors.join(" | ")
            )),
            nodes: Vec::new(),
            storages: Vec::new(),
            guests: Vec::new(),
            collected_at: Utc::now(),
        }
    }

    async fn fetch_from_endpoint(&self, base: &Url) -> Result<ClusterOverview, InfraError> {
        let version: PveEnvelope<PveVersion> = self.get_json(base, "/api2/json/version").await?;
        let status: PveEnvelope<Vec<PveClusterStatusEntry>> =
            self.get_json(base, "/api2/json/cluster/status").await?;
        let resources: PveEnvelope<Vec<PveResourceEntry>> =
            self.get_json(base, "/api2/json/cluster/resources").await?;

        let mut cluster_name = None;
        let mut quorate = None;
        let mut nodes_by_name: std::collections::BTreeMap<String, ProxmoxNodeSummary> =
            std::collections::BTreeMap::new();

        for entry in status.data {
            if entry.entry_type == "cluster" {
                cluster_name = Some(entry.name);
                quorate = entry.quorate.map(|q| q == 1);
            } else if entry.entry_type == "node" {
                let online = entry.online.unwrap_or(0) == 1;
                nodes_by_name.insert(
                    entry.name.clone(),
                    ProxmoxNodeSummary {
                        name: entry.name,
                        ip_hint: entry.ip,
                        status: if online {
                            "online".to_string()
                        } else {
                            "offline".to_string()
                        },
                        online,
                        cpu_usage_pct: None,
                        cpu_cores: None,
                        memory_used_bytes: None,
                        memory_total_bytes: None,
                        uptime_seconds: None,
                    },
                );
            }
        }

        let mut storages = Vec::new();
        let mut guests = Vec::new();

        for res in resources.data {
            match res.entry_type.as_str() {
                "node" => {
                    if let Some(node_name) = res.node {
                        let entry = nodes_by_name.entry(node_name.clone()).or_insert_with(|| {
                            ProxmoxNodeSummary {
                                name: node_name,
                                ip_hint: None,
                                status: res.status.clone().unwrap_or_else(|| "unknown".to_string()),
                                online: res.status.as_deref() == Some("online"),
                                cpu_usage_pct: None,
                                cpu_cores: None,
                                memory_used_bytes: None,
                                memory_total_bytes: None,
                                uptime_seconds: None,
                            }
                        });
                        if let Some(st) = res.status {
                            entry.online = st == "online";
                            entry.status = st;
                        }
                        entry.cpu_usage_pct = res.cpu.map(|c| (c * 1000.0).round() / 10.0);
                        entry.cpu_cores = res.maxcpu;
                        entry.memory_used_bytes = res.mem;
                        entry.memory_total_bytes = res.maxmem;
                        entry.uptime_seconds = res.uptime;
                    }
                }
                "qemu" | "lxc" => {
                    if let Some(vmid) = res.vmid {
                        guests.push(ProxmoxGuestSummary {
                            vmid,
                            name: res.name.unwrap_or_else(|| format!("guest-{vmid}")),
                            node: res.node.unwrap_or_default(),
                            resource_type: if res.entry_type == "qemu" {
                                "vm".to_string()
                            } else {
                                "lxc".to_string()
                            },
                            status: res.status.unwrap_or_else(|| "unknown".to_string()),
                            cpu_usage_pct: res.cpu.map(|c| (c * 1000.0).round() / 10.0),
                            max_cpu: res.maxcpu,
                            memory_used_bytes: res.mem,
                            memory_total_bytes: res.maxmem,
                            disk_total_bytes: res.maxdisk,
                            uptime_seconds: res.uptime,
                        });
                    }
                }
                "storage" => {
                    storages.push(ProxmoxStorageSummary {
                        storage: res.storage.unwrap_or_default(),
                        node: res.node.unwrap_or_default(),
                        storage_type: res.plugintype,
                        used_bytes: res.disk,
                        total_bytes: res.maxdisk,
                        status: res.status.unwrap_or_else(|| "unknown".to_string()),
                    });
                }
                _ => {}
            }
        }

        guests.sort_by_key(|g| g.vmid);
        storages.sort_by(|a, b| a.node.cmp(&b.node).then(a.storage.cmp(&b.storage)));

        let pve_version = version
            .data
            .version
            .or(version.data.release)
            .map(|v| format!("PVE {v}"));

        Ok(ClusterOverview {
            status: ClusterConnectionStatus::Connected,
            read_only_mode: true,
            active_endpoint: Some(base.to_string()),
            configured_endpoints: self.configured_endpoints(),
            cluster_name,
            pve_version,
            quorate,
            message: None,
            nodes: nodes_by_name.into_values().collect(),
            storages,
            guests,
            collected_at: Utc::now(),
        })
    }

    /// Exclusively performs HTTP `GET` requests.
    async fn get_json<T: DeserializeOwned>(&self, base: &Url, path: &str) -> Result<T, InfraError> {
        let token_id = self.config.api_token_id.as_deref().unwrap_or_default();
        let token_secret = self
            .config
            .api_token_secret
            .as_ref()
            .map(|s| s.expose_secret())
            .unwrap_or_default();
        let auth_value = format!("PVEAPIToken={token_id}={token_secret}");

        let target = base
            .join(path)
            .map_err(|err| InfraError::Config(format!("invalid proxmox url join: {err}")))?;

        let response = self
            .http
            .get(target)
            .header(header::AUTHORIZATION, auth_value)
            .send()
            .await?
            .error_for_status()?;

        Ok(response.json::<T>().await?)
    }
}
