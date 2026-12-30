use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::Utc;
use nightly_domain::{
    ClusterCatalog, ClusterConnectionStatus, ClusterOverview, ProxmoxGuestSummary,
    ProxmoxNetworkBridge, ProxmoxNodeSummary, ProxmoxStorageSummary, ProxmoxTemplateItem,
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

    pub fn unconfigured_for_endpoint(url: &str, timeout: Duration) -> Result<Self, InfraError> {
        let parsed = Url::parse(url)
            .map_err(|err| InfraError::Config(format!("invalid proxmox url '{url}': {err}")))?;
        Ok(Self {
            urls: vec![parsed],
            api_token_id: None,
            api_token_secret: None,
            ca_cert_path: None,
            insecure_skip_tls_verify: false,
            timeout,
            app_env: "development".to_string(),
        })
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

#[derive(Debug, Deserialize)]
struct PveStorageContentEntry {
    volid: String,
    #[serde(default)]
    content: Option<String>,
    #[serde(default)]
    format: Option<String>,
    #[serde(default)]
    size: Option<i64>,
}

#[derive(Debug, Deserialize)]
struct PveVmCatalogEntry {
    vmid: i64,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    template: Option<i64>,
    #[serde(default)]
    maxdisk: Option<i64>,
}

#[derive(Debug, Deserialize)]
struct PveNetworkEntry {
    iface: String,
    #[serde(rename = "type", default)]
    iface_type: Option<String>,
    #[serde(default)]
    active: Option<i64>,
    #[serde(default)]
    cidr: Option<String>,
    #[serde(default)]
    gateway: Option<String>,
}

struct CachedOverview {
    fetched_at: Instant,
    overview: ClusterOverview,
}

struct CachedCatalog {
    fetched_at: Instant,
    catalog: ClusterCatalog,
}

/// Strictly Read-Only Proxmox VE API Client.
///
/// SAFETY GUARANTEE (Delivery 1): this type exposes ONLY HTTP `GET` calls against
/// read-only inventory endpoints (`/version`, `/cluster/status`, `/cluster/resources`,
/// `/nodes/{node}/storage/local/content`, `/nodes/{node}/network`).
/// No mutating HTTP verb exists on this client.
type GuestIpCache =
    Arc<RwLock<std::collections::HashMap<(String, String, i32), (Instant, Option<String>)>>>;

#[derive(Clone)]
pub struct ProxmoxReadOnlyClient {
    config: Arc<ProxmoxConfig>,
    http: Client,
    cache: Arc<RwLock<Option<CachedOverview>>>,
    catalog_cache: Arc<RwLock<Option<CachedCatalog>>>,
    ip_cache: GuestIpCache,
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
            catalog_cache: Arc::new(RwLock::new(None)),
            ip_cache: Arc::new(RwLock::new(std::collections::HashMap::new())),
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
        {
            let mut guard = self.cache.write().await;
            *guard = Some(CachedOverview {
                fetched_at: Instant::now(),
                overview: overview.clone(),
            });
        }
        self.ip_cache.write().await.clear();
        overview
    }

    /// Resolve a precise external guest using current inventory/config, not user-supplied metadata.
    pub async fn external_guest_target(
        &self,
        node: &str,
        kind: &str,
        vmid: i32,
    ) -> Result<crate::proxmox_lifecycle::ExternalGuestTarget, InfraError> {
        use crate::proxmox_lifecycle::ExternalGuestTarget;
        let path = ExternalGuestTarget::config_path(node, kind, vmid)?;
        let overview = self.refresh().await;
        if !matches!(overview.status, ClusterConnectionStatus::Connected) {
            return Err(
                nightly_domain::DomainError::Conflict("cluster indisponível".into()).into(),
            );
        }
        let guest = overview
            .guests
            .iter()
            .find(|g| g.node == node && g.resource_type == kind && g.vmid == i64::from(vmid))
            .ok_or_else(|| {
                nightly_domain::DomainError::NotFound("guest indisponível no nó informado".into())
            })?;
        let base = overview
            .active_endpoint
            .as_deref()
            .and_then(|s| self.config.urls.iter().find(|u| u.as_str() == s))
            .ok_or_else(|| nightly_domain::DomainError::Conflict("endpoint indisponível".into()))?;
        let config: PveEnvelope<serde_json::Value> = self.get_json(base, &path).await?;
        ExternalGuestTarget::from_config(node, kind, vmid, &guest.name, &config.data)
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

    /// Returns cached read-only catalog of LXC archives, VM templates, bridges, and pools.
    pub async fn get_catalog(&self) -> ClusterCatalog {
        {
            let guard = self.catalog_cache.read().await;
            if let Some(cached) = guard.as_ref()
                && cached.fetched_at.elapsed() < Duration::from_secs(30)
            {
                return cached.catalog.clone();
            }
        }

        let overview = self.get_overview().await;
        let mut templates = Vec::new();
        let mut bridges = Vec::new();
        let mut storage_pools_set = std::collections::BTreeSet::new();

        for s in &overview.storages {
            if s.status == "available" && (s.storage != "local" || storage_pools_set.is_empty()) {
                storage_pools_set.insert(s.storage.clone());
            }
        }
        if storage_pools_set.is_empty() {
            storage_pools_set.insert("local-zfs".to_string());
        }

        let mut message = overview.message.clone();
        if let Some(active) = overview
            .active_endpoint
            .as_deref()
            .and_then(|s| Url::parse(s).ok())
        {
            for node in overview.nodes.iter().filter(|n| n.online) {
                let vm_path = format!("/api2/json/nodes/{}/qemu", node.name);
                match self
                    .get_json::<PveEnvelope<Vec<PveVmCatalogEntry>>>(&active, &vm_path)
                    .await
                {
                    Ok(env) => {
                        for vm in env.data.into_iter().filter(|vm| vm.template == Some(1)) {
                            let name = vm.name.unwrap_or_else(|| format!("VM {}", vm.vmid));
                            let inferred_os_type = if name.to_ascii_lowercase().contains("ubuntu") {
                                "ubuntu"
                            } else {
                                "debian"
                            };
                            templates.push(ProxmoxTemplateItem {
                                volid: format!("vm-template:{}", vm.vmid),
                                node: node.name.clone(),
                                content_type: "vm-template".to_string(),
                                format: name,
                                size_bytes: vm.maxdisk,
                                inferred_os_type: inferred_os_type.to_string(),
                            });
                        }
                    }
                    Err(err) => {
                        tracing::warn!(node = %node.name, error = %redact_secrets(&err.to_string()), "Failed reading VM templates");
                        message = Some(format!(
                            "Leitura parcial dos templates de VM no nó {}: {}",
                            node.name,
                            redact_secrets(&err.to_string())
                        ));
                    }
                }
                let content_path = format!("/api2/json/nodes/{}/storage/local/content", node.name);
                match self
                    .get_json::<PveEnvelope<Vec<PveStorageContentEntry>>>(&active, &content_path)
                    .await
                {
                    Ok(env) => {
                        for entry in env.data {
                            let content_type = entry.content.unwrap_or_default();
                            if !matches!(content_type.as_str(), "vztmpl" | "iso") {
                                continue;
                            }
                            let lower = entry.volid.to_ascii_lowercase();
                            let inferred_os_type = if lower.contains("alpine") {
                                "alpine"
                            } else if lower.contains("ubuntu") {
                                "ubuntu"
                            } else {
                                "debian"
                            }
                            .to_string();
                            templates.push(ProxmoxTemplateItem {
                                volid: entry.volid,
                                node: node.name.clone(),
                                content_type,
                                format: entry.format.unwrap_or_default(),
                                size_bytes: entry.size,
                                inferred_os_type,
                            });
                        }
                    }
                    Err(err) => {
                        tracing::warn!(node = %node.name, error = %redact_secrets(&err.to_string()), "Failed reading storage content");
                        message = Some(format!(
                            "Leitura parcial do catálogo de templates no nó {}: {}",
                            node.name,
                            redact_secrets(&err.to_string())
                        ));
                    }
                }

                let net_path = format!("/api2/json/nodes/{}/network", node.name);
                match self
                    .get_json::<PveEnvelope<Vec<PveNetworkEntry>>>(&active, &net_path)
                    .await
                {
                    Ok(env) => {
                        for entry in env.data {
                            let ty = entry.iface_type.unwrap_or_default();
                            if !matches!(ty.as_str(), "bridge" | "vnet") {
                                continue;
                            }
                            bridges.push(ProxmoxNetworkBridge {
                                iface: entry.iface,
                                node: node.name.clone(),
                                active: entry.active.unwrap_or(0) == 1,
                                cidr: entry.cidr,
                                gateway: entry.gateway,
                            });
                        }
                    }
                    Err(err) => {
                        tracing::warn!(node = %node.name, error = %redact_secrets(&err.to_string()), "Failed reading node networks");
                    }
                }
            }
        }

        templates.sort_by(|a, b| {
            a.node
                .cmp(&b.node)
                .then(a.content_type.cmp(&b.content_type))
                .then(a.volid.cmp(&b.volid))
        });
        bridges.sort_by(|a, b| a.node.cmp(&b.node).then(a.iface.cmp(&b.iface)));

        let catalog = ClusterCatalog {
            templates,
            bridges,
            storage_pools: storage_pools_set.into_iter().collect(),
            nodes: overview.nodes,
            message,
            collected_at: Utc::now(),
        };

        let mut guard = self.catalog_cache.write().await;
        *guard = Some(CachedCatalog {
            fetched_at: Instant::now(),
            catalog: catalog.clone(),
        });
        catalog
    }

    /// Best-effort read-only discovery of a running guest's primary non-loopback IPv4 address.
    pub async fn fetch_guest_ipv4(
        &self,
        node: &str,
        resource_type: &str,
        vmid: i32,
    ) -> Option<String> {
        if !self.config.is_token_configured() {
            return None;
        }
        let cache_key = (node.to_string(), resource_type.to_string(), vmid);
        {
            let guard = self.ip_cache.read().await;
            if let Some((fetched_at, value)) = guard.get(&cache_key)
                && fetched_at.elapsed() < Duration::from_secs(10)
            {
                return value.clone();
            }
        }

        let cached_ep = {
            let guard = self.cache.read().await;
            guard
                .as_ref()
                .and_then(|c| c.overview.active_endpoint.as_deref())
                .and_then(|s| Url::parse(s).ok())
        };
        let endpoints: Vec<Url> = if let Some(ep) = cached_ep {
            vec![ep]
        } else {
            self.config.urls.clone()
        };

        let mut found: Option<String> = None;
        for base in &endpoints {
            let candidate = match resource_type {
                "lxc" => {
                    let path = format!("/api2/json/nodes/{node}/lxc/{vmid}/interfaces");
                    match self
                        .get_json::<PveEnvelope<Vec<serde_json::Value>>>(base, &path)
                        .await
                    {
                        Ok(env) => extract_lxc_ipv4(&env.data),
                        Err(err) => {
                            tracing::debug!(vmid, %node, error = %redact_secrets(&err.to_string()), "Failed reading LXC interfaces");
                            None
                        }
                    }
                }
                "vm" | "qemu" => {
                    let path =
                        format!("/api2/json/nodes/{node}/qemu/{vmid}/agent/network-get-interfaces");
                    match self
                        .get_json::<PveEnvelope<serde_json::Value>>(base, &path)
                        .await
                    {
                        Ok(env) => env
                            .data
                            .get("result")
                            .and_then(|v| v.as_array())
                            .and_then(|ifaces| extract_qemu_agent_ipv4(ifaces)),
                        Err(_) => None,
                    }
                }
                _ => None,
            };
            if candidate.is_some() {
                found = candidate;
                break;
            }
        }

        self.ip_cache
            .write()
            .await
            .insert(cache_key, (Instant::now(), found.clone()));
        found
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

fn is_usable_ipv4(ip: &str) -> bool {
    let trimmed = ip.trim();
    !trimmed.is_empty()
        && !trimmed.starts_with("127.")
        && !trimmed.starts_with("169.254.")
        && trimmed.parse::<std::net::Ipv4Addr>().is_ok()
}

fn extract_lxc_ipv4(ifaces: &[serde_json::Value]) -> Option<String> {
    let mut ordered: Vec<&serde_json::Value> = ifaces
        .iter()
        .filter(|i| i["name"].as_str() != Some("lo"))
        .collect();
    if ordered.is_empty() {
        ordered = ifaces.iter().collect();
    }
    for iface in ordered {
        if let Some(addrs) = iface["ip-addresses"].as_array() {
            for addr in addrs {
                if addr["ip-address-type"].as_str() == Some("inet")
                    && let Some(ip) = addr["ip-address"].as_str()
                    && is_usable_ipv4(ip)
                {
                    return Some(ip.trim().to_string());
                }
            }
        }
        if let Some(inet) = iface["inet"].as_str()
            && let Some(ip) = inet.split('/').next()
            && is_usable_ipv4(ip)
        {
            return Some(ip.trim().to_string());
        }
    }
    None
}

fn extract_qemu_agent_ipv4(ifaces: &[serde_json::Value]) -> Option<String> {
    for iface in ifaces.iter().filter(|i| i["name"].as_str() != Some("lo")) {
        if let Some(addrs) = iface["ip-addresses"].as_array() {
            for addr in addrs {
                if addr["ip-address-type"].as_str() == Some("ipv4")
                    && let Some(ip) = addr["ip-address"].as_str()
                    && is_usable_ipv4(ip)
                {
                    return Some(ip.trim().to_string());
                }
            }
        }
    }
    None
}
