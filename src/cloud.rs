use std::collections::HashSet;
use std::fmt;
use std::fs;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use chrono::{DateTime, Utc};
use reqwest::StatusCode;
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;
use tracing::{debug, info, warn};

use crate::config::{CloudConfig, Config, ProfileConfig, parse_host_port};
use crate::health::{HealthResult, check_health, check_tcp_port, sanitize_text};
use crate::ssh::select_reachable_tunnel_port;
use crate::supervisor::{
    StateStore, TunnelState, format_duration, resolve_base_data_dir, spawn_detached_supervisor,
    stop_profile_tunnel,
};

pub const BILLING_WARNING: &str =
    "AVISO: apagar NO detiene el cobro; solo destruir detiene el cobro.";
const VULTR_BASE_URL: &str = "https://api.vultr.com/v2";
const WATCHDOG_INTERVAL_SECS: u64 = 300;
const API_RETRY_DELAYS_SECS: [u64; 4] = [1, 2, 4, 8];

pub type ProgressTx = mpsc::UnboundedSender<String>;

fn emit_progress(tx: Option<&ProgressTx>, msg: impl Into<String>) {
    let text = msg.into();
    info!("{text}");
    if let Some(ch) = tx {
        let _ = ch.send(text);
    }
}

/// Local persisted state for an active or adopted cloud instance.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CloudInstanceState {
    pub profile: String,
    pub provider: String,
    pub instance_id: String,
    pub ip: String,
    pub region: String,
    pub plan: String,
    pub os: String,
    pub created_at: DateTime<Utc>,
    pub label: String,
    pub tunnel_port: u16,
    #[serde(default)]
    pub tunnel_ports: Vec<u16>,
    pub ttl_hours: u64,
    pub hourly_rate_usd: f64,
    #[serde(default)]
    pub max_cost_usd: Option<f64>,
    #[serde(default)]
    pub tags: Vec<String>,
    pub status: String,
}

impl CloudInstanceState {
    pub fn is_persistent(&self) -> bool {
        self.ttl_hours == 0
    }

    pub fn uptime_secs(&self, now: DateTime<Utc>) -> u64 {
        now.signed_duration_since(self.created_at)
            .num_seconds()
            .max(0) as u64
    }

    pub fn uptime_hours(&self, now: DateTime<Utc>) -> f64 {
        self.uptime_secs(now) as f64 / 3600.0
    }

    pub fn estimated_cost_usd(&self, now: DateTime<Utc>) -> f64 {
        self.uptime_hours(now) * self.hourly_rate_usd
    }

    pub fn is_cost_exceeded(&self, now: DateTime<Utc>) -> bool {
        self.max_cost_usd
            .is_some_and(|cap| self.estimated_cost_usd(now) >= cap)
    }

    /// Remaining TTL in seconds (`None` when persistent `ttl_hours == 0`).
    pub fn ttl_remaining_secs(&self, now: DateTime<Utc>) -> Option<i64> {
        if self.ttl_hours == 0 {
            return None;
        }
        let ttl_total = (self.ttl_hours as i64).saturating_mul(3600);
        let elapsed = now.signed_duration_since(self.created_at).num_seconds();
        Some(ttl_total - elapsed)
    }

    /// Always `false` in persistent mode (`ttl_hours == 0`).
    pub fn is_ttl_expired(&self, now: DateTime<Utc>) -> bool {
        self.ttl_remaining_secs(now).is_some_and(|rem| rem <= 0)
    }

    pub fn format_ttl_remaining(&self, now: DateTime<Utc>) -> String {
        match self.ttl_remaining_secs(now) {
            None => "persistente".to_string(),
            Some(rem) if rem <= 0 => "EXPIRADO".to_string(),
            Some(rem) => format_duration(rem as u64),
        }
    }
}

/// File-backed atomic store for cloud instance metadata with strict `0600` permissions on Unix.
#[derive(Debug, Clone)]
pub struct CloudStateStore {
    dir: PathBuf,
}

impl CloudStateStore {
    pub fn default_store() -> Self {
        let base = if std::env::var("TETHER_STATE_DIR")
            .ok()
            .is_some_and(|v| !v.trim().is_empty())
        {
            resolve_base_data_dir()
        } else {
            resolve_base_data_dir().join("state")
        };
        Self { dir: base }
    }

    #[cfg(test)]
    pub fn with_dir(dir: PathBuf) -> Self {
        Self { dir }
    }

    fn state_path(&self, profile: &str) -> PathBuf {
        let safe_name: String = profile
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        self.dir.join(format!("cloud-{safe_name}.json"))
    }

    pub fn save_state(&self, state: &CloudInstanceState) -> Result<()> {
        fs::create_dir_all(&self.dir).with_context(|| {
            format!(
                "No se pudo crear directorio de estado cloud {}",
                self.dir.display()
            )
        })?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&self.dir, fs::Permissions::from_mode(0o700));
        }

        let target = self.state_path(&state.profile);
        let tmp = target.with_extension("json.tmp");
        let payload = serde_json::to_string_pretty(state)?;
        fs::write(&tmp, payload)?;

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600))?;
        }

        #[cfg(windows)]
        if target.exists() {
            let _ = fs::remove_file(&target);
        }
        fs::rename(&tmp, &target).with_context(|| {
            format!(
                "No se pudo guardar el estado cloud en {}",
                target.display()
            )
        })?;
        Ok(())
    }

    pub fn load_state(&self, profile: &str) -> Option<CloudInstanceState> {
        let path = self.state_path(profile);
        let raw = fs::read_to_string(path).ok()?;
        serde_json::from_str(&raw).ok()
    }

    pub fn remove_state(&self, profile: &str) -> Result<()> {
        let path = self.state_path(profile);
        if path.exists() {
            fs::remove_file(&path)?;
        }
        Ok(())
    }

    pub fn list_all_states(&self) -> Vec<CloudInstanceState> {
        let Ok(entries) = fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if let Some(name) = path.file_name().and_then(|s| s.to_str())
                && name.starts_with("cloud-")
                && name.ends_with(".json")
                && let Ok(raw) = fs::read_to_string(&path)
                && let Ok(parsed) = serde_json::from_str::<CloudInstanceState>(&raw)
            {
                out.push(parsed);
            }
        }
        out
    }
}

/// Resolve cloud API key strictly from environment variable or OS keyring.
/// Never reads from `tether.toml` and never logs the secret.
pub fn resolve_api_key(env_name: &str) -> Result<String> {
    if let Ok(val) = std::env::var(env_name) {
        let trimmed = val.trim();
        if !trimmed.is_empty() {
            return Ok(trimmed.to_string());
        }
    }

    if let Ok(entry) = keyring::Entry::new("tetherctl", env_name)
        && let Ok(secret) = entry.get_password()
    {
        let trimmed = secret.trim();
        if !trimmed.is_empty() {
            return Ok(trimmed.to_string());
        }
    }

    bail!(
        "No se encontró la API key en la variable de entorno '{env_name}' ni en el keyring del SO (servicio 'tetherctl', cuenta '{env_name}')."
    );
}

/// Collect all ports that `authorized_keys` must allow in `permitlisten="127.0.0.1:<p>"`:
/// SSH tunnel ports, `remote_bind` port (for `-R` data tunnels), and `control_port`s
/// (defaulting to `9010` for `tetherctl agent` when `extra_control_ports` is empty).
pub fn collect_permit_listen_ports(
    profile: &ProfileConfig,
    extra_control_ports: &[u16],
) -> Vec<u16> {
    let mut ports = Vec::new();
    let mut push_unique = |p: u16| {
        if p != 0 && !ports.contains(&p) {
            ports.push(p);
        }
    };

    for p in profile.effective_tunnel_ports() {
        push_unique(p);
    }
    if let Ok((_, rport)) = parse_host_port(&profile.remote_bind) {
        push_unique(rport);
    }
    if extra_control_ports.is_empty() {
        push_unique(9010);
    } else {
        for &cp in extra_control_ports {
            push_unique(cp);
        }
    }
    ports
}

/// Collect configured agent `control_port`s from `[agent]`, `[endpoints]`, and `[remote_endpoints]`.
pub fn cfg_control_ports_for_profile(cfg: &Config, profile: &ProfileConfig) -> Vec<u16> {
    let mut ports = Vec::new();
    if let Some(ag) = &cfg.agent {
        if ag.control_port != 0 {
            ports.push(ag.control_port);
        }
        for &tp in &ag.tunnel_ports {
            if tp != 0 && !ports.contains(&tp) {
                ports.push(tp);
            }
        }
    }
    if let Some(ep_name) = profile.remote_agent.as_deref() {
        if let Some(ep) = cfg.endpoints.get(ep_name)
            && !ports.contains(&ep.control_port)
        {
            ports.push(ep.control_port);
        }
        if let Some(ep) = cfg.remote_endpoints.get(ep_name)
            && !ports.contains(&ep.control_port)
        {
            ports.push(ep.control_port);
        }
    }
    if ports.is_empty() {
        ports.push(9010);
    }
    ports
}

/// Build the OpenSSH `authorized_keys` restriction prefix locking the key to port forwarding only.
pub fn build_authorized_keys_options(permit_listen_ports: &[u16]) -> String {
    let mut ports = Vec::new();
    for &p in permit_listen_ports {
        if p != 0 && !ports.contains(&p) {
            ports.push(p);
        }
    }
    if ports.is_empty() {
        ports.push(22);
    }
    let permit_clauses: Vec<String> = ports
        .iter()
        .map(|p| format!("permitlisten=\"127.0.0.1:{p}\""))
        .collect();
    format!("restrict,port-forwarding,{}", permit_clauses.join(","))
}

/// Render hardened cloud-init script that configures OpenSSH on port 22 and every port in `tunnel_ports`,
/// disables `ssh.socket` on Ubuntu 24.04+, enables `AllowTcpForwarding yes`, disables `GatewayPorts`,
/// restricts `/root/.ssh/authorized_keys` with `restrict,port-forwarding,permitlisten="127.0.0.1:<p>"`
/// (covering `tunnel_ports`, `remote_bind`, and agent `control_port`), and configures `ufw`.
pub fn render_cloud_init_user_data(
    tunnel_ports: &[u16],
    permit_listen_ports: &[u16],
    public_key: &str,
) -> String {
    let mut unique_ports = Vec::new();
    for &p in tunnel_ports {
        if p != 0 && !unique_ports.contains(&p) {
            unique_ports.push(p);
        }
    }

    let mut extra_ports_sshd = String::new();
    let mut ufw_extra = String::new();
    for port in &unique_ports {
        if *port != 22 {
            extra_ports_sshd.push_str(&format!("      Port {port}\n"));
            ufw_extra.push_str(&format!("  - ufw allow {port}/tcp\n"));
        }
    }

    let permit_src = if permit_listen_ports.is_empty() {
        &unique_ports[..]
    } else {
        permit_listen_ports
    };
    let auth_opts = build_authorized_keys_options(permit_src);
    let clean_key = public_key.trim().replace('\'', "");
    let restricted_key_line = format!("{auth_opts} {clean_key}");

    format!(
        r#"#cloud-config
package_update: false
write_files:
  - path: /etc/ssh/sshd_config.d/99-tetherctl.conf
    permissions: '0644'
    content: |
      Port 22
{extra_ports_sshd}      AllowTcpForwarding yes
      GatewayPorts no
      PermitRootLogin prohibit-password
      PasswordAuthentication no
      KbdInteractiveAuthentication no
      PubkeyAuthentication yes
      ClientAliveInterval 15
      ClientAliveCountMax 3
runcmd:
  - install -d -m 0700 /root/.ssh
  - printf '%s\n' '{restricted_key_line}' > /root/.ssh/authorized_keys
  - chmod 0600 /root/.ssh/authorized_keys
  - ufw allow 22/tcp
{ufw_extra}  - ufw --force enable || true
  - systemctl disable --now ssh.socket || true
  - systemctl enable --now ssh.service || true
  - systemctl restart ssh || systemctl restart sshd
"#
    )
}

pub fn encode_cloud_init_b64(
    tunnel_ports: &[u16],
    permit_listen_ports: &[u16],
    public_key: &str,
) -> String {
    BASE64.encode(
        render_cloud_init_user_data(tunnel_ports, permit_listen_ports, public_key).as_bytes(),
    )
}

#[derive(Debug, Clone)]
pub struct CreateInstanceRequest {
    pub label: String,
    pub hostname: String,
    pub region: String,
    pub plan: String,
    pub os: String,
    pub ssh_key_id: String,
    pub user_data_b64: String,
    pub tags: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderInstance {
    pub id: String,
    pub label: String,
    pub main_ip: String,
    pub region: String,
    pub plan: String,
    pub os: String,
    pub status: String,
    pub power_status: String,
    pub date_created: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
}

/// Abstract cloud provider trait allowing additional backends beyond Vultr.
pub trait Provider: Send + Sync {
    fn name(&self) -> &str;

    fn ensure_ssh_key(
        &self,
        name: &str,
        public_key: &str,
    ) -> impl Future<Output = Result<String>> + Send;

    fn create_instance(
        &self,
        req: &CreateInstanceRequest,
    ) -> impl Future<Output = Result<ProviderInstance>> + Send;

    fn get_instance(
        &self,
        id: &str,
    ) -> impl Future<Output = Result<Option<ProviderInstance>>> + Send;

    fn list_instances(
        &self,
        label_prefix: Option<&str>,
    ) -> impl Future<Output = Result<Vec<ProviderInstance>>> + Send;

    fn delete_instance(&self, id: &str) -> impl Future<Output = Result<()>> + Send;

    fn plan_hourly_rate(&self, plan: &str) -> impl Future<Output = Result<f64>> + Send;
}

/// Vultr API v2 provider backed by `reqwest` (`rustls`).
pub struct VultrProvider {
    client: reqwest::Client,
    api_key: String,
    base_url: String,
}

impl fmt::Debug for VultrProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VultrProvider")
            .field("base_url", &self.base_url)
            .field("api_key", &"[REDACTED]")
            .finish()
    }
}

impl VultrProvider {
    pub fn new(api_key: String) -> Result<Self> {
        Self::with_base_url(api_key, VULTR_BASE_URL.to_string())
    }

    pub fn with_base_url(api_key: String, base_url: String) -> Result<Self> {
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(30))
            .user_agent("tetherctl/0.3")
            .build()
            .context("No se pudo inicializar el cliente HTTP para Vultr")?;
        Ok(Self {
            client,
            api_key,
            base_url: base_url.trim_end_matches('/').to_string(),
        })
    }

    async fn send_with_retry<F>(&self, mut build: F) -> Result<reqwest::Response>
    where
        F: FnMut() -> reqwest::RequestBuilder,
    {
        let mut last_err: Option<String> = None;
        for (attempt, delay_secs) in API_RETRY_DELAYS_SECS.iter().enumerate() {
            let resp = build().bearer_auth(&self.api_key).send().await;

            match resp {
                Ok(r)
                    if r.status() == StatusCode::TOO_MANY_REQUESTS
                        || r.status().is_server_error() =>
                {
                    let status = r.status();
                    let body = r.text().await.unwrap_or_default();
                    let clean = sanitize_text(&format!("HTTP {status}: {body}"));
                    warn!(attempt = attempt + 1, error = %clean, "Error transitorio en API Vultr; reintentando");
                    last_err = Some(clean);
                }
                Ok(r) => return Ok(r),
                Err(e) => {
                    let clean = sanitize_text(&e.to_string());
                    warn!(attempt = attempt + 1, error = %clean, "Error de red contra API Vultr; reintentando");
                    last_err = Some(clean);
                }
            }

            if attempt + 1 < API_RETRY_DELAYS_SECS.len() {
                tokio::time::sleep(Duration::from_secs(*delay_secs)).await;
            }
        }

        bail!(
            "API Vultr falló tras {} intentos: {}",
            API_RETRY_DELAYS_SECS.len(),
            last_err.unwrap_or_else(|| "error desconocido".to_string())
        )
    }

    async fn resolve_os_id(&self, os_slug_or_id: &str) -> Result<u64> {
        if let Ok(id) = os_slug_or_id.trim().parse::<u64>() {
            return Ok(id);
        }

        let url = format!("{}/os?per_page=500", self.base_url);
        let resp = self.send_with_retry(|| self.client.get(&url)).await?;
        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            bail!(
                "No se pudo listar sistemas operativos en Vultr ({status}): {}",
                sanitize_text(&body)
            );
        }

        let payload: VultrOsListResponse = resp.json().await?;
        let needle = normalize_os_needle(os_slug_or_id);
        if let Some(found) = payload.os.iter().find(|entry| {
            let name_norm = entry.name.to_ascii_lowercase();
            name_norm.contains(&needle) || name_norm.eq_ignore_ascii_case(os_slug_or_id)
        }) {
            return Ok(found.id);
        }

        if needle.contains("24.04") && needle.contains("ubuntu") {
            return Ok(2284);
        }
        bail!("Sistema operativo '{os_slug_or_id}' no encontrado en Vultr /v2/os");
    }
}

fn normalize_os_needle(raw: &str) -> String {
    raw.trim()
        .to_ascii_lowercase()
        .replace(['-', '_'], " ")
}

#[derive(Debug, Deserialize)]
struct VultrSshKeysResponse {
    #[serde(default)]
    ssh_keys: Vec<VultrSshKey>,
}

#[derive(Debug, Deserialize)]
struct VultrSshKeyResponse {
    ssh_key: VultrSshKey,
}

#[derive(Debug, Deserialize)]
struct VultrSshKey {
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    ssh_key: String,
}

#[derive(Debug, Deserialize)]
struct VultrOsListResponse {
    #[serde(default)]
    os: Vec<VultrOsEntry>,
}

#[derive(Debug, Deserialize)]
struct VultrOsEntry {
    id: u64,
    name: String,
}

#[derive(Debug, Deserialize)]
struct VultrPlansResponse {
    #[serde(default)]
    plans: Vec<VultrPlanEntry>,
}

#[derive(Debug, Deserialize)]
struct VultrPlanEntry {
    id: String,
    #[serde(default)]
    monthly_cost: f64,
    #[serde(default)]
    hourly_cost: Option<f64>,
}

#[derive(Debug, Deserialize)]
struct VultrInstanceResponse {
    instance: VultrInstanceRaw,
}

#[derive(Debug, Deserialize)]
struct VultrInstancesResponse {
    #[serde(default)]
    instances: Vec<VultrInstanceRaw>,
}

#[derive(Debug, Deserialize)]
struct VultrInstanceRaw {
    id: String,
    #[serde(default)]
    label: String,
    #[serde(default)]
    main_ip: String,
    #[serde(default)]
    region: String,
    #[serde(default)]
    plan: String,
    #[serde(default)]
    os: String,
    #[serde(default)]
    status: String,
    #[serde(default)]
    power_status: String,
    #[serde(default)]
    date_created: Option<String>,
    #[serde(default)]
    tags: Vec<String>,
}

impl From<VultrInstanceRaw> for ProviderInstance {
    fn from(raw: VultrInstanceRaw) -> Self {
        Self {
            id: raw.id,
            label: raw.label,
            main_ip: raw.main_ip,
            region: raw.region,
            plan: raw.plan,
            os: raw.os,
            status: raw.status,
            power_status: raw.power_status,
            date_created: raw.date_created,
            tags: raw.tags,
        }
    }
}

fn key_core(pubkey: &str) -> &str {
    let mut parts = pubkey.split_whitespace();
    match (parts.next(), parts.next()) {
        (Some(_alg), Some(b64)) => b64,
        _ => pubkey.trim(),
    }
}

impl Provider for VultrProvider {
    fn name(&self) -> &str {
        "vultr"
    }

    async fn ensure_ssh_key(&self, name: &str, public_key: &str) -> Result<String> {
        let list_url = format!("{}/ssh-keys?per_page=500", self.base_url);
        let resp = self.send_with_retry(|| self.client.get(&list_url)).await?;
        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            bail!(
                "Error listando llaves SSH en Vultr ({status}): {}",
                sanitize_text(&body)
            );
        }
        let keys_resp: VultrSshKeysResponse = resp.json().await?;
        let target_core = key_core(public_key);
        if let Some(existing) = keys_resp
            .ssh_keys
            .into_iter()
            .find(|k| key_core(&k.ssh_key) == target_core || k.name == name)
        {
            return Ok(existing.id);
        }

        let create_url = format!("{}/ssh-keys", self.base_url);
        let payload = serde_json::json!({
            "name": name,
            "ssh_key": public_key.trim(),
        });
        let create_resp = self
            .send_with_retry(|| self.client.post(&create_url).json(&payload))
            .await?;
        if !create_resp.status().is_success() {
            let status = create_resp.status();
            let body = create_resp.text().await.unwrap_or_default();
            bail!(
                "Error subiendo llave SSH a Vultr ({status}): {}",
                sanitize_text(&body)
            );
        }
        let parsed: VultrSshKeyResponse = create_resp.json().await?;
        Ok(parsed.ssh_key.id)
    }

    async fn create_instance(&self, req: &CreateInstanceRequest) -> Result<ProviderInstance> {
        let os_id = self.resolve_os_id(&req.os).await?;
        let url = format!("{}/instances", self.base_url);
        let payload = serde_json::json!({
            "region": req.region,
            "plan": req.plan,
            "os_id": os_id,
            "label": req.label,
            "hostname": req.hostname,
            "sshkey_id": [req.ssh_key_id],
            "user_data": req.user_data_b64,
            "tags": req.tags,
            "backups": "disabled",
            "enable_ipv6": false
        });

        let resp = self
            .send_with_retry(|| self.client.post(&url).json(&payload))
            .await?;
        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            bail!(
                "Error creando instancia en Vultr ({status}): {}",
                sanitize_text(&body)
            );
        }
        let parsed: VultrInstanceResponse = resp.json().await?;
        Ok(parsed.instance.into())
    }

    async fn get_instance(&self, id: &str) -> Result<Option<ProviderInstance>> {
        let url = format!("{}/instances/{id}", self.base_url);
        let resp = self.send_with_retry(|| self.client.get(&url)).await?;
        if resp.status() == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            bail!(
                "Error consultando instancia '{id}' en Vultr ({status}): {}",
                sanitize_text(&body)
            );
        }
        let parsed: VultrInstanceResponse = resp.json().await?;
        Ok(Some(parsed.instance.into()))
    }

    async fn list_instances(&self, label_prefix: Option<&str>) -> Result<Vec<ProviderInstance>> {
        let url = format!("{}/instances?per_page=500", self.base_url);
        let resp = self.send_with_retry(|| self.client.get(&url)).await?;
        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            bail!(
                "Error listando instancias en Vultr ({status}): {}",
                sanitize_text(&body)
            );
        }
        let parsed: VultrInstancesResponse = resp.json().await?;
        let items = parsed
            .instances
            .into_iter()
            .map(ProviderInstance::from)
            .filter(|inst| label_prefix.is_none_or(|prefix| inst.label.starts_with(prefix)))
            .collect();
        Ok(items)
    }

    async fn delete_instance(&self, id: &str) -> Result<()> {
        let url = format!("{}/instances/{id}", self.base_url);
        let resp = self.send_with_retry(|| self.client.delete(&url)).await?;
        if resp.status() == StatusCode::NOT_FOUND || resp.status().is_success() {
            return Ok(());
        }
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        bail!(
            "Error destruyendo instancia '{id}' en Vultr ({status}): {}",
            sanitize_text(&body)
        );
    }

    async fn plan_hourly_rate(&self, plan: &str) -> Result<f64> {
        let url = format!("{}/plans?per_page=500", self.base_url);
        if let Ok(resp) = self.send_with_retry(|| self.client.get(&url)).await
            && resp.status().is_success()
            && let Ok(parsed) = resp.json::<VultrPlansResponse>().await
            && let Some(found) = parsed.plans.into_iter().find(|p| p.id == plan)
        {
            if let Some(hourly) = found.hourly_cost
                && hourly > 0.0
            {
                return Ok(hourly);
            }
            if found.monthly_cost > 0.0 {
                return Ok(found.monthly_cost / 730.0);
            }
        }
        Ok(fallback_plan_hourly_rate(plan))
    }
}

/// Built-in fallback hourly pricing for common Vultr plans when offline or cached.
pub fn fallback_plan_hourly_rate(plan: &str) -> f64 {
    match plan.trim() {
        "vc2-1c-0.5gb" => 0.004,
        "vc2-1c-1gb" => 0.007,
        "vc2-1c-2gb" => 0.015,
        "vc2-2c-4gb" => 0.030,
        "vc2-4c-8gb" => 0.060,
        _ => 0.007,
    }
}

pub fn build_vultr_provider(cloud: &CloudConfig) -> Result<VultrProvider> {
    let api_key = resolve_api_key(&cloud.api_key_env)?;
    VultrProvider::new(api_key)
}

/// Create and bootstrap a cloud instance for `profile_name` using `Provider`.
/// Cleans up orphan instances with the same label or created ID if provisioning fails midway.
pub async fn cloud_create_with_provider<P: Provider>(
    provider: &P,
    cloud_cfg: &CloudConfig,
    profile_name: &str,
    profile: &ProfileConfig,
    ttl_override: Option<u64>,
    extra_control_ports: &[u16],
    progress: Option<&ProgressTx>,
) -> Result<CloudInstanceState> {
    let store = CloudStateStore::default_store();
    if let Some(existing) = store.load_state(profile_name)
        && let Ok(Some(live)) = provider.get_instance(&existing.instance_id).await
        && live.status != "deleting"
    {
        bail!(
            "El perfil '{profile_name}' ya tiene una instancia activa ({}, IP {}). Usa 'cloud destroy' o 'cloud recreate'.",
            existing.instance_id,
            live.main_ip
        );
    }

    let pub_key_path = cloud_cfg.expanded_ssh_key_path()?;
    let public_key = fs::read_to_string(&pub_key_path).with_context(|| {
        format!(
            "No se pudo leer la clave pública SSH en {}",
            pub_key_path.display()
        )
    })?;
    if public_key.trim().is_empty() {
        bail!("La clave pública SSH {} está vacía", pub_key_path.display());
    }

    let label = profile.cloud_label(profile_name);
    let tags = build_cloud_tags(profile_name);
    let tunnel_ports = profile.effective_tunnel_ports();
    let permit_ports = collect_permit_listen_ports(profile, extra_control_ports);
    let region = profile
        .cloud_region
        .clone()
        .unwrap_or_else(|| cloud_cfg.default_region.clone());
    let plan = profile
        .cloud_plan
        .clone()
        .unwrap_or_else(|| cloud_cfg.default_plan.clone());
    let os = profile
        .cloud_os
        .clone()
        .unwrap_or_else(|| cloud_cfg.default_os.clone());
    let ttl_hours = ttl_override.unwrap_or(profile.cloud_ttl_hours);

    if let Ok(orphans) = provider.list_instances(Some(&label)).await {
        for orphan in orphans {
            if orphan.label == label {
                warn!(id = %orphan.id, label = %label, "Limpiando instancia huérfana previa");
                let _ = provider.delete_instance(&orphan.id).await;
            }
        }
    }

    emit_progress(
        progress,
        format!("Verificando llave SSH en {}...", provider.name()),
    );
    let ssh_key_id = provider
        .ensure_ssh_key(&format!("tetherctl-{profile_name}"), &public_key)
        .await?;

    emit_progress(
        progress,
        format!(
            "Creando instancia {plan} en {region} ({os}, puertos {:?})...",
            tunnel_ports
        ),
    );
    let req = CreateInstanceRequest {
        label: label.clone(),
        hostname: label.clone(),
        region: region.clone(),
        plan: plan.clone(),
        os: os.clone(),
        ssh_key_id,
        user_data_b64: encode_cloud_init_b64(&tunnel_ports, &permit_ports, &public_key),
        tags: tags.clone(),
    };
    let created = provider.create_instance(&req).await?;
    let instance_id = created.id.clone();

    let res = wait_and_bootstrap_instance(
        provider,
        cloud_cfg,
        profile_name,
        &instance_id,
        &label,
        &region,
        &plan,
        &os,
        &tunnel_ports,
        ttl_hours,
        profile.max_cost_usd,
        &tags,
        progress,
    )
    .await;

    match res {
        Ok(state) => {
            store.save_state(&state)?;
            emit_progress(
                progress,
                format!(
                    "Instancia {} lista en {} (puerto activo {}). {}",
                    state.instance_id, state.ip, state.tunnel_port, BILLING_WARNING
                ),
            );
            Ok(state)
        }
        Err(err) => {
            warn!(id = %instance_id, "Fallo durante aprovisionamiento; destruyendo instancia huérfana");
            let _ = provider.delete_instance(&instance_id).await;
            Err(err)
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn wait_and_bootstrap_instance<P: Provider>(
    provider: &P,
    cloud_cfg: &CloudConfig,
    profile_name: &str,
    instance_id: &str,
    label: &str,
    region: &str,
    plan: &str,
    os: &str,
    tunnel_ports: &[u16],
    ttl_hours: u64,
    max_cost_usd: Option<f64>,
    tags: &[String],
    progress: Option<&ProgressTx>,
) -> Result<CloudInstanceState> {
    emit_progress(
        progress,
        format!("Esperando estado active e IP pública para {instance_id}..."),
    );

    let mut live_ip = String::new();
    let mut live_status = String::from("pending");
    for attempt in 0..60 {
        if let Some(inst) = provider.get_instance(instance_id).await? {
            live_status = inst.status.clone();
            if inst.status == "active"
                && !inst.main_ip.is_empty()
                && inst.main_ip != "0.0.0.0"
            {
                live_ip = inst.main_ip;
                break;
            }
        }
        debug!(attempt, status = %live_status, "Esperando activación de instancia");
        tokio::time::sleep(Duration::from_secs(5)).await;
    }

    if live_ip.is_empty() {
        bail!("Timeout esperando que la instancia {instance_id} pase a estado active con IP válida");
    }

    emit_progress(
        progress,
        format!(
            "Instancia activa en {live_ip}; probando SSH/cloud-init en puertos {:?}...",
            tunnel_ports
        ),
    );
    let mut selected_port = tunnel_ports.first().copied().unwrap_or(22);
    let mut ssh_ready = false;
    for _ in 0..36 {
        let (chosen, ok) =
            select_reachable_tunnel_port(&live_ip, tunnel_ports, Duration::from_secs(2)).await;
        if ok {
            selected_port = chosen;
            ssh_ready = true;
            break;
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
    if !ssh_ready {
        warn!(ip = %live_ip, ports = ?tunnel_ports, "SSH aún no respondió; guardando puerto primario igualmente");
    }

    let hourly_rate_usd = match cloud_cfg.hourly_rate_usd {
        Some(r) => r,
        None => provider.plan_hourly_rate(plan).await.unwrap_or(0.007),
    };

    Ok(CloudInstanceState {
        profile: profile_name.to_string(),
        provider: provider.name().to_string(),
        instance_id: instance_id.to_string(),
        ip: live_ip,
        region: region.to_string(),
        plan: plan.to_string(),
        os: os.to_string(),
        created_at: Utc::now(),
        label: label.to_string(),
        tunnel_port: selected_port,
        tunnel_ports: tunnel_ports.to_vec(),
        ttl_hours,
        hourly_rate_usd,
        max_cost_usd,
        tags: tags.to_vec(),
        status: live_status,
    })
}

/// Build standardized cloud tags from profile name and optional `TETHER_OWNER` / `TETHER_PURPOSE`.
pub fn build_cloud_tags(profile_name: &str) -> Vec<String> {
    build_cloud_tags_with_env(
        profile_name,
        std::env::var("TETHER_OWNER").ok().as_deref(),
        std::env::var("TETHER_PURPOSE").ok().as_deref(),
    )
}

fn build_cloud_tags_with_env(
    profile_name: &str,
    owner: Option<&str>,
    purpose: Option<&str>,
) -> Vec<String> {
    let mut tags = Vec::new();
    if let Some(o) = owner.map(str::trim).filter(|s| !s.is_empty()) {
        tags.push(format!("owner:{o}"));
    }
    tags.push(format!("profile:{profile_name}"));
    if let Some(p) = purpose.map(str::trim).filter(|s| !s.is_empty()) {
        tags.push(format!("purpose:{p}"));
    }
    tags
}

/// Destroy cloud instance for `profile_name`, checking active tunnels unless `force` is set.
pub async fn cloud_destroy_with_provider<P: Provider>(
    provider: &P,
    profile_name: &str,
    force: bool,
    progress: Option<&ProgressTx>,
) -> Result<()> {
    let tunnel_store = StateStore::default_store();
    if let Some(t_state) = tunnel_store.load_state(profile_name)
        && t_state.state != TunnelState::Stopped
    {
        if !force {
            bail!(
                "El perfil '{profile_name}' tiene un túnel activo (estado: {}). Detén el túnel primero o usa --force.",
                t_state.state
            );
        }
        emit_progress(progress, format!("Deteniendo túnel activo de '{profile_name}'..."));
        let _ = stop_profile_tunnel(profile_name);
    }

    let cloud_store = CloudStateStore::default_store();
    let Some(cloud_state) = cloud_store.load_state(profile_name) else {
        bail!(
            "No existe estado cloud local para '{profile_name}'. Usa 'cloud list' o 'cloud adopt'."
        );
    };

    emit_progress(
        progress,
        format!("Destruyendo instancia {} en {}...", cloud_state.instance_id, provider.name()),
    );
    provider.delete_instance(&cloud_state.instance_id).await?;

    for _ in 0..24 {
        match provider.get_instance(&cloud_state.instance_id).await {
            Ok(None) => break,
            Ok(Some(_)) => tokio::time::sleep(Duration::from_secs(3)).await,
            Err(_) => break,
        }
    }

    cloud_store.remove_state(profile_name)?;
    emit_progress(
        progress,
        format!(
            "Instancia {} destruida y estado local eliminado (cobro detenido).",
            cloud_state.instance_id
        ),
    );
    Ok(())
}

/// Recreate cloud instance in one step (`destroy` + `create` + bootstrap).
pub async fn cloud_recreate_with_provider<P: Provider>(
    provider: &P,
    cloud_cfg: &CloudConfig,
    profile_name: &str,
    profile: &ProfileConfig,
    extra_control_ports: &[u16],
    progress: Option<&ProgressTx>,
) -> Result<CloudInstanceState> {
    let cloud_store = CloudStateStore::default_store();
    if cloud_store.load_state(profile_name).is_some() {
        cloud_destroy_with_provider(provider, profile_name, true, progress).await?;
    }
    cloud_create_with_provider(
        provider,
        cloud_cfg,
        profile_name,
        profile,
        None,
        extra_control_ports,
        progress,
    )
    .await
}

/// Adopt an existing provider instance and reconstruct local state.
pub async fn cloud_adopt_with_provider<P: Provider>(
    provider: &P,
    cloud_cfg: &CloudConfig,
    profile_name: &str,
    profile: &ProfileConfig,
    instance_id: &str,
) -> Result<CloudInstanceState> {
    let Some(inst) = provider.get_instance(instance_id).await? else {
        bail!("No se encontró la instancia '{instance_id}' en {}", provider.name());
    };
    let created_at = inst
        .date_created
        .as_deref()
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|dt| dt.with_timezone(&Utc))
        .unwrap_or_else(Utc::now);
    let hourly_rate_usd = match cloud_cfg.hourly_rate_usd {
        Some(r) => r,
        None => provider.plan_hourly_rate(&inst.plan).await.unwrap_or(0.007),
    };

    let tunnel_ports = profile.effective_tunnel_ports();
    let state = CloudInstanceState {
        profile: profile_name.to_string(),
        provider: provider.name().to_string(),
        instance_id: inst.id,
        ip: inst.main_ip,
        region: inst.region,
        plan: inst.plan,
        os: inst.os,
        created_at,
        label: if inst.label.is_empty() {
            profile.cloud_label(profile_name)
        } else {
            inst.label
        },
        tunnel_port: profile.effective_tunnel_port(),
        tunnel_ports,
        ttl_hours: profile.cloud_ttl_hours,
        hourly_rate_usd,
        max_cost_usd: profile.max_cost_usd,
        tags: if inst.tags.is_empty() {
            build_cloud_tags(profile_name)
        } else {
            inst.tags
        },
        status: inst.status,
    };
    CloudStateStore::default_store().save_state(&state)?;
    Ok(state)
}

/// Find and destroy orphan instances in the provider whose label matches `prefix_filter`
/// and whose `instance_id` is NOT registered in the local `CloudStateStore`.
pub async fn cloud_reap_with_provider<P: Provider>(
    provider: &P,
    store: &CloudStateStore,
    prefix_filter: Option<&str>,
    dry_run: bool,
) -> Result<Vec<ProviderInstance>> {
    let remote = provider.list_instances(prefix_filter).await?;
    let tracked_ids: HashSet<String> = store
        .list_all_states()
        .into_iter()
        .map(|s| s.instance_id)
        .collect();

    let mut reaped = Vec::new();
    for inst in remote {
        if tracked_ids.contains(&inst.id) {
            continue;
        }
        if !dry_run {
            info!(
                id = %inst.id,
                label = %inst.label,
                ip = %inst.main_ip,
                "cloud reap: destruyendo instancia huérfana no registrada localmente"
            );
            provider.delete_instance(&inst.id).await?;
        }
        reaped.push(inst);
    }
    Ok(reaped)
}

/// Evaluate whether a cloud instance should be destroyed by the watchdog (`TTL` or `max_cost_usd`).
pub fn watchdog_destroy_reason(
    state: &CloudInstanceState,
    now: DateTime<Utc>,
) -> Option<&'static str> {
    if !state.is_persistent() && state.is_ttl_expired(now) {
        return Some("TTL expirado");
    }
    if state.is_cost_exceeded(now) {
        return Some("Tope máximo de costo (max_cost_usd) alcanzado");
    }
    None
}

/// Evaluate whether a cloud instance should be destroyed by the TTL/cost watchdog.
#[cfg(test)]
pub fn should_watchdog_destroy(state: &CloudInstanceState, now: DateTime<Utc>) -> bool {
    watchdog_destroy_reason(state, now).is_some()
}

/// Run the 5-minute TTL + `max_cost_usd` watchdog loop for `profile_name`.
pub async fn run_cloud_watchdog(
    cfg: &Config,
    profile_name: &str,
    profile: &ProfileConfig,
) -> Result<()> {
    let cloud_cfg = cfg.require_cloud()?;
    let provider = build_vultr_provider(cloud_cfg)?;
    let cloud_store = CloudStateStore::default_store();
    let tunnel_store = StateStore::default_store();

    info!(
        profile = %profile_name,
        mode = %profile.lifecycle_mode_label(),
        ttl_hours = profile.cloud_ttl_hours,
        max_cost_usd = ?profile.max_cost_usd,
        "Iniciando cloud watchdog (intervalo 5 min)"
    );

    let shutdown = watchdog_shutdown_signal();
    tokio::pin!(shutdown);

    let mut tick = tokio::time::interval(Duration::from_secs(WATCHDOG_INTERVAL_SECS));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    loop {
        tokio::select! {
            _ = &mut shutdown => {
                info!(profile = %profile_name, "Cloud watchdog detenido por señal");
                return Ok(());
            }
            _ = tick.tick() => {
                if let Some(state) = cloud_store.load_state(profile_name) {
                    let now = Utc::now();
                    if let Some(reason) = watchdog_destroy_reason(&state, now) {
                        let event_msg = format!(
                            "Cloud watchdog ({reason}): destruyendo instancia {} (costo est. ${:.4} USD)",
                            state.instance_id,
                            state.estimated_cost_usd(now)
                        );
                        warn!(profile = %profile_name, "{event_msg}");
                        if let Some(mut tst) = tunnel_store.load_state(profile_name) {
                            tst.record_external_error(event_msg);
                            let _ = tunnel_store.save_state(&tst);
                        }
                        if let Err(e) = cloud_destroy_with_provider(&provider, profile_name, true, None).await {
                            warn!(profile = %profile_name, error = %sanitize_text(&e.to_string()), "Error destruyendo instancia desde watchdog");
                        }
                    } else if state.is_persistent() {
                        debug!(profile = %profile_name, instance_id = %state.instance_id, "Instancia en modo persistente; sin autodestrucción");
                    } else {
                        debug!(
                            profile = %profile_name,
                            ttl_remaining = %state.format_ttl_remaining(now),
                            "Instancia efímera dentro de TTL/presupuesto"
                        );
                    }
                }
            }
        }
    }
}

/// Update DuckDNS record for `profile.duckdns_domain` using `TETHER_DUCKDNS_TOKEN`.
pub async fn cloud_update_dns(
    cloud_cfg: &CloudConfig,
    profile_name: &str,
    profile: &ProfileConfig,
) -> Result<String> {
    let domain = profile.duckdns_domain.as_deref().with_context(|| {
        format!("Perfil '{profile_name}' no define duckdns_domain en tether.toml")
    })?;
    let token_env = &cloud_cfg.duckdns_token_env;
    let token = std::env::var(token_env)
        .ok()
        .filter(|v| !v.trim().is_empty())
        .with_context(|| format!("Falta variable de entorno '{token_env}' para DuckDNS"))?;

    let cloud_state = CloudStateStore::default_store()
        .load_state(profile_name)
        .with_context(|| format!("No hay instancia cloud activa para '{profile_name}'"))?;

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .build()?;
    let resp = client
        .get("https://www.duckdns.org/update")
        .query(&[
            ("domains", domain.trim()),
            ("token", token.trim()),
            ("ip", cloud_state.ip.as_str()),
        ])
        .send()
        .await
        .map_err(|e| anyhow::anyhow!("Error llamando a DuckDNS: {}", sanitize_text(&e.to_string())))?;

    let body = resp.text().await.unwrap_or_default();
    if body.trim() != "OK" {
        bail!("DuckDNS respondió '{}'", sanitize_text(body.trim()));
    }
    Ok(format!(
        "DuckDNS '{}.duckdns.org' actualizado a {}",
        domain.trim().trim_end_matches(".duckdns.org"),
        cloud_state.ip
    ))
}

#[derive(Debug, Clone, Serialize)]
pub struct SessionStartSummary {
    pub profile: String,
    pub cloud_instance: Option<CloudInstanceState>,
    pub supervisor_pid: u32,
    pub health: HealthResult,
    pub billing_warning: Option<String>,
}

/// Start a complete session: create/recreate cloud instance if `[cloud]` configured and needed,
/// launch detached tunnel supervisor, and run an initial health check.
pub async fn session_start(
    config_path: &Path,
    cfg: &Config,
    profile_name: &str,
    fresh: bool,
    ttl_override: Option<u64>,
) -> Result<SessionStartSummary> {
    let (_, profile) = cfg.get_profile(Some(profile_name))?;
    let cloud_store = CloudStateStore::default_store();

    let cloud_instance = if let Some(cloud_cfg) = &cfg.cloud {
        let provider = build_vultr_provider(cloud_cfg)?;
        let ctrl_ports = cfg_control_ports_for_profile(cfg, profile);
        let existing = cloud_store.load_state(profile_name);
        if fresh {
            if existing.is_some() {
                cloud_destroy_with_provider(&provider, profile_name, true, None).await?;
            }
            Some(
                cloud_create_with_provider(
                    &provider,
                    cloud_cfg,
                    profile_name,
                    profile,
                    ttl_override,
                    &ctrl_ports,
                    None,
                )
                .await?,
            )
        } else if let Some(st) = existing {
            if let Ok(Some(_)) = provider.get_instance(&st.instance_id).await {
                Some(st)
            } else {
                Some(
                    cloud_create_with_provider(
                        &provider,
                        cloud_cfg,
                        profile_name,
                        profile,
                        ttl_override,
                        &ctrl_ports,
                        None,
                    )
                    .await?,
                )
            }
        } else if profile.ssh_host.trim().eq_ignore_ascii_case("auto") {
            Some(
                cloud_create_with_provider(
                    &provider,
                    cloud_cfg,
                    profile_name,
                    profile,
                    ttl_override,
                    &ctrl_ports,
                    None,
                )
                .await?,
            )
        } else {
            None
        }
    } else {
        None
    };

    let supervisor_pid = spawn_detached_supervisor(config_path, profile_name)?;

    for _ in 0..16 {
        if check_tcp_port(&profile.local_bind, Duration::from_millis(400))
            .await
            .is_ok()
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }

    let health = check_health(&profile.effective_health_url(), Duration::from_secs(8)).await;
    let billing_warning = cloud_instance.as_ref().map(|_| BILLING_WARNING.to_string());

    Ok(SessionStartSummary {
        profile: profile_name.to_string(),
        cloud_instance,
        supervisor_pid,
        health,
        billing_warning,
    })
}

/// Stop tunnel session and optionally destroy the cloud instance (`--destroy` or `auto_destroy_on_stop`).
pub async fn session_stop(
    cfg: &Config,
    profile_name: &str,
    destroy_flag: bool,
) -> Result<(bool, bool)> {
    let (_, profile) = cfg.get_profile(Some(profile_name))?;
    let stopped_tunnel = stop_profile_tunnel(profile_name)?;
    let should_destroy = destroy_flag || profile.auto_destroy_on_stop;
    let mut destroyed_cloud = false;

    if should_destroy
        && let Some(cloud_cfg) = &cfg.cloud
        && CloudStateStore::default_store()
            .load_state(profile_name)
            .is_some()
    {
        let provider = build_vultr_provider(cloud_cfg)?;
        cloud_destroy_with_provider(&provider, profile_name, true, None).await?;
        destroyed_cloud = true;
    }

    Ok((stopped_tunnel, destroyed_cloud))
}

async fn watchdog_shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut sigterm = signal(SignalKind::terminate()).ok();
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = async {
                if let Some(ref mut s) = sigterm {
                    s.recv().await;
                } else {
                    std::future::pending::<()>().await;
                }
            } => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[test]
    fn cloud_instance_cost_ttl_and_max_cost_logic() {
        let created = DateTime::parse_from_rfc3339("2026-12-16T00:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let now = DateTime::parse_from_rfc3339("2026-12-16T10:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let later = DateTime::parse_from_rfc3339("2026-12-18T01:00:00Z")
            .unwrap()
            .with_timezone(&Utc);

        let eph = CloudInstanceState {
            profile: "lab-http".to_string(),
            provider: "vultr".to_string(),
            instance_id: "inst-1".to_string(),
            ip: "203.0.113.50".to_string(),
            region: "mia".to_string(),
            plan: "vc2-1c-1gb".to_string(),
            os: "ubuntu-24.04".to_string(),
            created_at: created,
            label: "tether-lab-http".to_string(),
            tunnel_port: 8080,
            tunnel_ports: vec![8080, 443],
            ttl_hours: 48,
            hourly_rate_usd: 0.007,
            max_cost_usd: Some(0.05),
            tags: vec!["profile:lab-http".to_string()],
            status: "active".to_string(),
        };

        // At 10h, cost = 0.07 >= 0.05 -> max_cost_usd triggers even before 48h TTL!
        assert!(eph.is_cost_exceeded(now));
        assert!(should_watchdog_destroy(&eph, now));

        let mut under_budget = eph.clone();
        under_budget.max_cost_usd = Some(2.00);
        assert!(!under_budget.is_cost_exceeded(now));
        assert!(!should_watchdog_destroy(&under_budget, now));
        assert!(should_watchdog_destroy(&under_budget, later));

        let mut pers = under_budget.clone();
        pers.ttl_hours = 0;
        pers.max_cost_usd = None;
        assert!(pers.is_persistent());
        assert!(!should_watchdog_destroy(&pers, later));
        assert_eq!(pers.format_ttl_remaining(later), "persistente");
    }

    #[test]
    fn cloud_init_hardens_sshd_firewall_and_authorized_keys() {
        let script = render_cloud_init_user_data(
            &[8080, 443],
            &[8080, 443, 9000, 9010],
            "ssh-ed25519 AAAA_KEY user@host",
        );
        assert!(script.contains("Port 22"));
        assert!(script.contains("Port 8080"));
        assert!(script.contains("Port 443"));
        assert!(script.contains("AllowTcpForwarding yes"));
        assert!(script.contains("GatewayPorts no"));
        assert!(script.contains("ufw allow 8080/tcp"));
        assert!(script.contains("ufw allow 443/tcp"));
        assert!(script.contains("systemctl disable --now ssh.socket || true"));
        assert!(script.contains(
            "restrict,port-forwarding,permitlisten=\"127.0.0.1:8080\",permitlisten=\"127.0.0.1:443\",permitlisten=\"127.0.0.1:9000\",permitlisten=\"127.0.0.1:9010\" ssh-ed25519 AAAA_KEY user@host"
        ));
    }

    #[tokio::test]
    async fn cloud_reap_destroys_only_untracked_orphans() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let deleted = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let deleted_clone = Arc::clone(&deleted);

        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let del = Arc::clone(&deleted_clone);
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let first = req.lines().next().unwrap_or("");
                    let (status, body) = if first.starts_with("GET /v2/instances") {
                        (
                            "200 OK",
                            r#"{"instances":[
                                {"id":"tracked-1","label":"tether-a","main_ip":"203.0.113.10","region":"mia","plan":"vc2-1c-1gb","os":"ubuntu","status":"active","power_status":"running"},
                                {"id":"orphan-2","label":"tether-b","main_ip":"203.0.113.11","region":"mia","plan":"vc2-1c-1gb","os":"ubuntu","status":"active","power_status":"running"}
                            ]}"#,
                        )
                    } else if let Some(rest) = first.strip_prefix("DELETE /v2/instances/") {
                        let id = rest.split_whitespace().next().unwrap_or("");
                        del.lock().unwrap().push(id.to_string());
                        ("204 No Content", "")
                    } else {
                        ("404 Not Found", "{}")
                    };
                    let resp = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                });
            }
        });

        let tmp_dir = std::env::temp_dir().join(format!("tetherctl-reap-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp_dir);
        let store = CloudStateStore::with_dir(tmp_dir.clone());
        store
            .save_state(&CloudInstanceState {
                profile: "a".to_string(),
                provider: "vultr".to_string(),
                instance_id: "tracked-1".to_string(),
                ip: "203.0.113.10".to_string(),
                region: "mia".to_string(),
                plan: "vc2-1c-1gb".to_string(),
                os: "ubuntu".to_string(),
                created_at: Utc::now(),
                label: "tether-a".to_string(),
                tunnel_port: 8080,
                tunnel_ports: vec![8080],
                ttl_hours: 48,
                hourly_rate_usd: 0.007,
                max_cost_usd: None,
                tags: vec!["profile:a".to_string()],
                status: "active".to_string(),
            })
            .unwrap();

        let provider =
            VultrProvider::with_base_url("KEY".to_string(), format!("http://{addr}/v2")).unwrap();
        let reaped = cloud_reap_with_provider(&provider, &store, Some("tether-"), false)
            .await
            .unwrap();
        assert_eq!(reaped.len(), 1);
        assert_eq!(reaped[0].id, "orphan-2");
        assert_eq!(*deleted.lock().unwrap(), vec!["orphan-2".to_string()]);
        let _ = fs::remove_dir_all(&tmp_dir);
    }

    #[tokio::test]
    async fn vultr_provider_handles_retries_and_crud_against_mock_server() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_clone = Arc::clone(&calls);
        let captured_post_body = Arc::new(std::sync::Mutex::new(String::new()));
        let post_body_clone = Arc::clone(&captured_post_body);

        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let counter = Arc::clone(&calls_clone);
                let post_body_ref = Arc::clone(&post_body_clone);
                tokio::spawn(async move {
                    let mut buf = [0u8; 8192];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    let req_str = String::from_utf8_lossy(&buf[..n]);
                    let first_line = req_str.lines().next().unwrap_or("");
                    let idx = counter.fetch_add(1, Ordering::SeqCst);

                    let (status, body) = if first_line.starts_with("GET /v2/ssh-keys") && idx == 0
                    {
                        ("500 Internal Server Error", r#"{"error":"transient"}"#)
                    } else if first_line.starts_with("GET /v2/ssh-keys") {
                        (
                            "200 OK",
                            r#"{"ssh_keys":[{"id":"key-1","name":"tetherctl-test","ssh_key":"ssh-ed25519 AAAATEST"}]}"#,
                        )
                    } else if first_line.starts_with("GET /v2/os") {
                        (
                            "200 OK",
                            r#"{"os":[{"id":2284,"name":"Ubuntu 24.04 LTS x64"}]}"#,
                        )
                    } else if first_line.starts_with("POST /v2/instances") {
                        if let Some((_, payload)) = req_str.split_once("\r\n\r\n") {
                            *post_body_ref.lock().unwrap() = payload.to_string();
                        }
                        (
                            "202 Accepted",
                            r#"{"instance":{"id":"inst-99","label":"tether-test","main_ip":"203.0.113.42","region":"mia","plan":"vc2-1c-1gb","os":"Ubuntu 24.04 LTS x64","status":"active","power_status":"running","date_created":"2026-12-16T00:00:00Z","tags":["owner:alice","profile:test"]}}"#,
                        )
                    } else if first_line.starts_with("GET /v2/instances/inst-99") {
                        (
                            "200 OK",
                            r#"{"instance":{"id":"inst-99","label":"tether-test","main_ip":"203.0.113.42","region":"mia","plan":"vc2-1c-1gb","os":"Ubuntu 24.04 LTS x64","status":"active","power_status":"running"}}"#,
                        )
                    } else if first_line.starts_with("DELETE /v2/instances/inst-99") {
                        ("204 No Content", "")
                    } else if first_line.starts_with("GET /v2/plans") {
                        (
                            "200 OK",
                            r#"{"plans":[{"id":"vc2-1c-1gb","monthly_cost":5.0,"hourly_cost":0.007}]}"#,
                        )
                    } else {
                        ("404 Not Found", "{}")
                    };

                    let resp = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                });
            }
        });

        let provider =
            VultrProvider::with_base_url("SECRET_KEY_123".to_string(), format!("http://{addr}/v2"))
                .unwrap();
        assert!(format!("{provider:?}").contains("[REDACTED]"));
        assert!(!format!("{provider:?}").contains("SECRET_KEY_123"));

        let key_id = provider
            .ensure_ssh_key("tetherctl-test", "ssh-ed25519 AAAATEST user@host")
            .await
            .unwrap();
        assert_eq!(key_id, "key-1");

        let created = provider
            .create_instance(&CreateInstanceRequest {
                label: "tether-test".to_string(),
                hostname: "tether-test".to_string(),
                region: "mia".to_string(),
                plan: "vc2-1c-1gb".to_string(),
                os: "ubuntu-24.04".to_string(),
                ssh_key_id: key_id,
                user_data_b64: encode_cloud_init_b64(&[8080], &[8080, 9000, 9010], "ssh-ed25519 AAAATEST"),
                tags: vec!["owner:alice".to_string(), "profile:test".to_string()],
            })
            .await
            .unwrap();
        assert_eq!(created.id, "inst-99");
        assert_eq!(created.main_ip, "203.0.113.42");
        assert_eq!(
            created.tags,
            vec!["owner:alice".to_string(), "profile:test".to_string()]
        );
        let sent_json: serde_json::Value =
            serde_json::from_str(&captured_post_body.lock().unwrap()).unwrap();
        assert_eq!(
            sent_json["tags"],
            serde_json::json!(["owner:alice", "profile:test"])
        );

        let fetched = provider.get_instance("inst-99").await.unwrap().unwrap();
        assert_eq!(fetched.status, "active");

        let rate = provider.plan_hourly_rate("vc2-1c-1gb").await.unwrap();
        assert!((rate - 0.007).abs() < 1e-6);

        provider.delete_instance("inst-99").await.unwrap();
    }

    #[test]
    fn build_cloud_tags_includes_profile_and_optional_env_vars() {
        assert_eq!(
            build_cloud_tags_with_env("lab-http", None, Some("")),
            vec!["profile:lab-http".to_string()]
        );
        assert_eq!(
            build_cloud_tags_with_env("lab-http", Some("sec-team"), Some("audit-tunnel")),
            vec![
                "owner:sec-team".to_string(),
                "profile:lab-http".to_string(),
                "purpose:audit-tunnel".to_string()
            ]
        );
    }
}
