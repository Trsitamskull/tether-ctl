use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

/// Top-level `tether.toml` configuration.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default)]
    pub cloud: Option<CloudConfig>,
    #[serde(default)]
    pub agent: Option<AgentConfig>,
    #[serde(default)]
    pub diag: DiagConfig,
    #[serde(default)]
    pub endpoints: BTreeMap<String, EndpointConfig>,
    #[serde(default)]
    pub remote_endpoints: BTreeMap<String, RemoteEndpointConfig>,
    #[serde(default)]
    pub profiles: BTreeMap<String, ProfileConfig>,
}

/// Hard allowlist of profile fields modifiable via remote remediation (`set_profile_option`).
/// Security-critical fields (`ssh_user`, `identity_file`, `known_hosts_file`, `proxy_command`)
/// are permanently excluded.
pub const HARD_REMOTE_ADMIN_ALLOWLIST: &[&str] = &[
    "local_bind",
    "remote_bind",
    "health_url",
    "tunnel_ports",
    "check_interval_secs",
    "max_failures",
    "keepalive_jitter_secs",
];

fn default_remote_admin_allowlist() -> Vec<String> {
    HARD_REMOTE_ADMIN_ALLOWLIST
        .iter()
        .map(|s| (*s).to_string())
        .collect()
}

fn default_true() -> bool {
    true
}

fn default_diag_max_snapshots() -> usize {
    5
}

fn default_diag_interval_secs() -> u64 {
    60
}

fn default_diag_max_snapshot_bytes() -> usize {
    262_144
}

/// Offline failure diagnostic snapshot configuration (`[diag]`).
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DiagConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_true")]
    pub on_fail: bool,
    #[serde(default = "default_diag_max_snapshots")]
    pub max_snapshots: usize,
    #[serde(default = "default_diag_interval_secs")]
    pub interval_secs: u64,
    #[serde(default = "default_true")]
    pub include_system_info: bool,
    #[serde(default = "default_diag_max_snapshot_bytes")]
    pub max_snapshot_bytes: usize,
}

impl Default for DiagConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            on_fail: true,
            max_snapshots: default_diag_max_snapshots(),
            interval_secs: default_diag_interval_secs(),
            include_system_info: true,
            max_snapshot_bytes: default_diag_max_snapshot_bytes(),
        }
    }
}

impl DiagConfig {
    pub fn validate(&self) -> Result<()> {
        if self.max_snapshots == 0 {
            bail!("[diag].max_snapshots debe ser >= 1");
        }
        if self.interval_secs < 5 {
            bail!("[diag].interval_secs debe ser >= 5");
        }
        if self.max_snapshot_bytes < 4096 {
            bail!("[diag].max_snapshot_bytes debe ser >= 4096");
        }
        Ok(())
    }
}

/// Global cloud provider configuration (`[cloud]`).
/// API keys are NEVER stored here; only the environment variable / keyring entry name.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CloudConfig {
    #[serde(default = "default_provider")]
    pub provider: String,
    #[serde(default = "default_api_key_env")]
    pub api_key_env: String,
    #[serde(default = "default_region")]
    pub default_region: String,
    #[serde(default = "default_plan")]
    pub default_plan: String,
    #[serde(default = "default_os")]
    pub default_os: String,
    #[serde(default = "default_ssh_key_path")]
    pub ssh_key_path: String,
    #[serde(default)]
    pub hourly_rate_usd: Option<f64>,
    #[serde(default = "default_duckdns_token_env")]
    pub duckdns_token_env: String,
}

impl Default for CloudConfig {
    fn default() -> Self {
        Self {
            provider: default_provider(),
            api_key_env: default_api_key_env(),
            default_region: default_region(),
            default_plan: default_plan(),
            default_os: default_os(),
            ssh_key_path: default_ssh_key_path(),
            hourly_rate_usd: None,
            duckdns_token_env: default_duckdns_token_env(),
        }
    }
}

impl CloudConfig {
    pub fn validate(&self) -> Result<()> {
        if !self.provider.trim().eq_ignore_ascii_case("vultr") {
            bail!(
                "Proveedor cloud '{}' no soportado (actualmente solo 'vultr')",
                self.provider
            );
        }
        if self.api_key_env.trim().is_empty() {
            bail!("[cloud].api_key_env no puede estar vacío");
        }
        if self.default_region.trim().is_empty() {
            bail!("[cloud].default_region no puede estar vacío");
        }
        if self.default_plan.trim().is_empty() {
            bail!("[cloud].default_plan no puede estar vacío");
        }
        if self.default_os.trim().is_empty() {
            bail!("[cloud].default_os no puede estar vacío");
        }
        if self.ssh_key_path.trim().is_empty() {
            bail!("[cloud].ssh_key_path no puede estar vacío");
        }
        if let Some(rate) = self.hourly_rate_usd
            && rate < 0.0
        {
            bail!("[cloud].hourly_rate_usd no puede ser negativo");
        }
        Ok(())
    }

    pub fn expanded_ssh_key_path(&self) -> Result<PathBuf> {
        expand_tilde(&self.ssh_key_path)
    }
}

/// Endpoint control agent daemon configuration (`[agent]`).
/// Token secrets are NEVER stored here; only the env var / keyring entry name.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AgentConfig {
    #[serde(default = "default_agent_listen")]
    pub listen: String,
    #[serde(default = "default_control_port")]
    pub control_port: u16,
    #[serde(default = "default_agent_token_env")]
    pub token_env: String,
    #[serde(default = "default_agent_ssh_host")]
    pub ssh_host: String,
    #[serde(default = "default_ssh_port")]
    pub ssh_port: u16,
    #[serde(default)]
    pub tunnel_ports: Vec<u16>,
    #[serde(default = "default_agent_ssh_user")]
    pub ssh_user: String,
    #[serde(default)]
    pub identity_file: Option<String>,
    #[serde(default)]
    pub known_hosts_file: Option<String>,
    #[serde(default)]
    pub profiles: Vec<String>,
    #[serde(default)]
    pub allow_remote_destroy: bool,
    #[serde(default)]
    pub allow_remote_admin: bool,
    #[serde(default = "default_remote_admin_allowlist")]
    pub remote_admin_allowlist: Vec<String>,
    #[serde(default = "default_true")]
    pub audit_log: bool,
    #[serde(default)]
    pub name: Option<String>,
}

impl Default for AgentConfig {
    fn default() -> Self {
        Self {
            listen: default_agent_listen(),
            control_port: default_control_port(),
            token_env: default_agent_token_env(),
            ssh_host: default_agent_ssh_host(),
            ssh_port: default_ssh_port(),
            tunnel_ports: Vec::new(),
            ssh_user: default_agent_ssh_user(),
            identity_file: None,
            known_hosts_file: None,
            profiles: Vec::new(),
            allow_remote_destroy: false,
            allow_remote_admin: false,
            remote_admin_allowlist: default_remote_admin_allowlist(),
            audit_log: true,
            name: None,
        }
    }
}

impl AgentConfig {
    pub fn validate(&self) -> Result<()> {
        parse_host_port(&self.listen).context("[agent].listen inválido")?;
        if self.control_port == 0 {
            bail!("[agent].control_port debe ser >= 1");
        }
        if self.token_env.trim().is_empty() {
            bail!("[agent].token_env no puede estar vacío");
        }
        if self.ssh_host.trim().is_empty() {
            bail!("[agent].ssh_host no puede estar vacío");
        }
        if self.ssh_port == 0 {
            bail!("[agent].ssh_port debe ser >= 1");
        }
        if self.tunnel_ports.contains(&0) {
            bail!("[agent].tunnel_ports no puede contener puerto 0");
        }
        if self.ssh_user.trim().is_empty() {
            bail!("[agent].ssh_user no puede estar vacío");
        }
        if let Some(id) = &self.identity_file
            && id.trim().is_empty()
        {
            bail!("[agent].identity_file no puede ser una cadena vacía (omite el campo para usar ssh-agent)");
        }
        for key in &self.remote_admin_allowlist {
            if !HARD_REMOTE_ADMIN_ALLOWLIST.contains(&key.as_str()) {
                bail!(
                    "[agent].remote_admin_allowlist contiene un campo prohibido '{key}'. Permitidos: {}",
                    HARD_REMOTE_ADMIN_ALLOWLIST.join(", ")
                );
            }
        }
        Ok(())
    }

    pub fn listen_port(&self) -> Result<u16> {
        let (_, port) = parse_host_port(&self.listen)?;
        Ok(port)
    }

    pub fn expanded_identity_file(&self) -> Result<Option<PathBuf>> {
        self.identity_file
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(expand_tilde)
            .transpose()
    }

    pub fn expanded_known_hosts(&self) -> Result<PathBuf> {
        match &self.known_hosts_file {
            Some(p) if !p.trim().is_empty() => expand_tilde(p),
            _ => expand_tilde("~/.ssh/known_hosts"),
        }
    }

    pub fn effective_name(&self) -> String {
        self.name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("local-agent")
            .to_string()
    }

    /// Ordered deduplicated SSH ports for the control channel, inheriting `[agent].profiles`
    /// fallback `tunnel_ports` when `[agent].tunnel_ports` is omitted.
    pub fn effective_tunnel_ports(&self, profiles: &BTreeMap<String, ProfileConfig>) -> Vec<u16> {
        let mut ports = Vec::new();
        let mut push_unique = |p: u16| {
            if p != 0 && !ports.contains(&p) {
                ports.push(p);
            }
        };
        if !self.tunnel_ports.is_empty() {
            for &p in &self.tunnel_ports {
                push_unique(p);
            }
            push_unique(self.ssh_port);
        } else {
            push_unique(self.ssh_port);
            for pname in &self.profiles {
                if let Some(prof) = profiles.get(pname) {
                    for p in prof.effective_tunnel_ports() {
                        push_unique(p);
                    }
                }
            }
        }
        if ports.is_empty() {
            ports.push(self.ssh_port.max(22));
        }
        ports
    }
}

/// Endpoint control target definition (`[endpoints.<name>]`, preferred in v0.3.0+).
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct EndpointConfig {
    pub vps_host: String,
    #[serde(default = "default_ssh_port")]
    pub vps_port: u16,
    #[serde(default = "default_agent_ssh_user")]
    pub vps_user: String,
    #[serde(default)]
    pub identity_file: Option<String>,
    #[serde(default = "default_control_port")]
    pub control_port: u16,
    #[serde(default = "default_agent_token_env")]
    pub token_env: String,
    #[serde(default)]
    pub known_hosts_file: Option<String>,
}

impl EndpointConfig {
    pub fn validate(&self, name: &str) -> Result<()> {
        if self.vps_host.trim().is_empty() {
            bail!("[endpoints.{name}].vps_host no puede estar vacío");
        }
        if self.vps_port == 0 {
            bail!("[endpoints.{name}].vps_port debe ser >= 1");
        }
        if self.vps_user.trim().is_empty() {
            bail!("[endpoints.{name}].vps_user no puede estar vacío");
        }
        if self.control_port == 0 {
            bail!("[endpoints.{name}].control_port debe ser >= 1");
        }
        if self.token_env.trim().is_empty() {
            bail!("[endpoints.{name}].token_env no puede estar vacío");
        }
        if let Some(id) = &self.identity_file
            && id.trim().is_empty()
        {
            bail!("[endpoints.{name}].identity_file no puede estar vacío");
        }
        Ok(())
    }
}

/// Remote endpoint control target definition (`[remote_endpoints.<name>]`).
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RemoteEndpointConfig {
    pub ssh_host: String,
    #[serde(default = "default_ssh_port")]
    pub ssh_port: u16,
    #[serde(default)]
    pub tunnel_ports: Vec<u16>,
    #[serde(default = "default_agent_ssh_user")]
    pub ssh_user: String,
    #[serde(default)]
    pub identity_file: Option<String>,
    #[serde(default = "default_control_port")]
    pub control_port: u16,
    #[serde(default = "default_agent_token_env")]
    pub token_env: String,
    #[serde(default)]
    pub known_hosts_file: Option<String>,
}

impl RemoteEndpointConfig {
    pub fn validate(&self, name: &str) -> Result<()> {
        if self.ssh_host.trim().is_empty() {
            bail!("[remote_endpoints.{name}].ssh_host no puede estar vacío");
        }
        if self.ssh_port == 0 {
            bail!("[remote_endpoints.{name}].ssh_port debe ser >= 1");
        }
        if self.ssh_user.trim().is_empty() {
            bail!("[remote_endpoints.{name}].ssh_user no puede estar vacío");
        }
        if self.control_port == 0 {
            bail!("[remote_endpoints.{name}].control_port debe ser >= 1");
        }
        if self.token_env.trim().is_empty() {
            bail!("[remote_endpoints.{name}].token_env no puede estar vacío");
        }
        if let Some(id) = &self.identity_file
            && id.trim().is_empty()
        {
            bail!("[remote_endpoints.{name}].identity_file no puede estar vacío");
        }
        Ok(())
    }
}

fn default_provider() -> String {
    "vultr".to_string()
}

fn default_api_key_env() -> String {
    "TETHER_VULTR_API_KEY".to_string()
}

fn default_region() -> String {
    "mia".to_string()
}

fn default_plan() -> String {
    "vc2-1c-1gb".to_string()
}

fn default_os() -> String {
    "ubuntu-24.04".to_string()
}

fn default_ssh_key_path() -> String {
    "~/.ssh/id_ed25519.pub".to_string()
}

fn default_duckdns_token_env() -> String {
    "TETHER_DUCKDNS_TOKEN".to_string()
}

fn default_agent_listen() -> String {
    "127.0.0.1:9010".to_string()
}

fn default_control_port() -> u16 {
    9010
}

fn default_agent_token_env() -> String {
    "TETHER_AGENT_TOKEN".to_string()
}

fn default_agent_ssh_host() -> String {
    "auto".to_string()
}

fn default_agent_ssh_user() -> String {
    "root".to_string()
}

/// Tunnel direction mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum TunnelMode {
    /// Local port forwarding (`ssh -L local_bind:remote_bind`).
    Local,
    /// Reverse/remote port forwarding (`ssh -R remote_bind:local_bind`).
    Reverse,
}

impl std::fmt::Display for TunnelMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TunnelMode::Local => write!(f, "local"),
            TunnelMode::Reverse => write!(f, "reverse"),
        }
    }
}

/// SSH transport backend.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SshBackend {
    /// Pure-Rust `russh` implementation (default).
    #[default]
    Russh,
    /// System `ssh` binary fallback with strict non-interactive options.
    Openssh,
}

impl std::fmt::Display for SshBackend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SshBackend::Russh => write!(f, "russh"),
            SshBackend::Openssh => write!(f, "openssh"),
        }
    }
}

/// Configuration for a single SSH tunnel profile.
///
/// `#[serde(deny_unknown_fields)]` ensures plaintext password fields or API keys
/// are rejected at load time.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ProfileConfig {
    pub mode: TunnelMode,
    pub ssh_host: String,
    #[serde(default = "default_ssh_port")]
    pub ssh_port: u16,
    #[serde(default)]
    pub tunnel_port: Option<u16>,
    /// Ordered list of fallback SSH tunnel ports (`tunnel_ports` supersedes `tunnel_port` when non-empty).
    #[serde(default)]
    pub tunnel_ports: Vec<u16>,
    pub ssh_user: String,
    /// Private key path; omit (`None`) to use `ssh-agent` (`SSH_AUTH_SOCK` / Windows agent / Pageant).
    #[serde(default)]
    pub identity_file: Option<String>,
    pub local_bind: String,
    pub remote_bind: String,
    #[serde(default)]
    pub health_url: Option<String>,
    #[serde(default = "default_check_interval_secs")]
    pub check_interval_secs: u64,
    #[serde(default = "default_max_failures")]
    pub max_failures: u32,
    #[serde(default)]
    pub backend: SshBackend,
    #[serde(default)]
    pub known_hosts_file: Option<String>,
    /// Ephemeral TTL in hours (`> 0` = ephemeral; `0` = persistent).
    #[serde(default)]
    pub cloud_ttl_hours: u64,
    /// Destroy the cloud instance automatically when `session stop` runs.
    #[serde(default)]
    pub auto_destroy_on_stop: bool,
    /// Label prefix applied to cloud instances for discovery and adoption.
    #[serde(default = "default_label_prefix")]
    pub label_prefix: String,
    #[serde(default)]
    pub cloud_region: Option<String>,
    #[serde(default)]
    pub cloud_plan: Option<String>,
    #[serde(default)]
    pub cloud_os: Option<String>,
    #[serde(default)]
    pub duckdns_domain: Option<String>,
    /// Logical name of the remote endpoint entry in `[remote_endpoints.*]` for `remote` commands.
    #[serde(default)]
    pub remote_agent: Option<String>,
    /// Hard cost cap in USD for ephemeral cloud instances (`None` = disabled).
    #[serde(default)]
    pub max_cost_usd: Option<f64>,
    /// Optional keepalive jitter in seconds around 15s (e.g. 3 -> 12..=18s).
    #[serde(default)]
    pub keepalive_jitter_secs: u64,
    /// Optional SSH ProxyCommand (e.g. HTTP CONNECT wrapper for mandatory-proxy environments).
    #[serde(default)]
    pub proxy_command: Option<String>,
}

fn default_ssh_port() -> u16 {
    22
}

fn default_check_interval_secs() -> u64 {
    20
}

fn default_max_failures() -> u32 {
    3
}

fn default_label_prefix() -> String {
    "tether".to_string()
}

impl Config {
    /// Load and validate `tether.toml` from disk.
    pub fn load(path: &Path) -> Result<Self> {
        let raw = fs::read_to_string(path)
            .with_context(|| format!("No se pudo leer la configuración en {}", path.display()))?;
        let cfg: Config = toml::from_str(&raw)
            .with_context(|| format!("Error al parsear TOML en {}", path.display()))?;
        cfg.validate()?;
        Ok(cfg)
    }

    pub fn validate(&self) -> Result<()> {
        if let Some(cloud) = &self.cloud {
            cloud.validate()?;
        }
        if let Some(agent) = &self.agent {
            agent.validate()?;
        }
        self.diag.validate()?;
        for (name, ep) in &self.endpoints {
            ep.validate(name)?;
        }
        for (name, ep) in &self.remote_endpoints {
            ep.validate(name)?;
        }
        for (name, profile) in &self.profiles {
            profile.validate(name)?;
        }
        Ok(())
    }

    /// Persist configuration atomically back to `tether.toml` after validating all sections.
    pub fn save(&self, path: &Path) -> Result<()> {
        self.validate()?;
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }
        let content = toml::to_string_pretty(self)
            .context("No se pudo serializar la configuración a TOML")?;
        let tmp = path.with_extension("toml.tmp");
        fs::write(&tmp, content)
            .with_context(|| format!("No se pudo escribir archivo temporal {}", tmp.display()))?;
        #[cfg(windows)]
        if path.exists() {
            let _ = fs::remove_file(path);
        }
        fs::rename(&tmp, path)
            .with_context(|| format!("No se pudo guardar configuración en {}", path.display()))?;
        Ok(())
    }

    /// Resolve a profile by explicit name (`--profile` / `TETHER_PROFILE`) or fail clearly.
    pub fn get_profile<'a>(&'a self, name: Option<&str>) -> Result<(&'a str, &'a ProfileConfig)> {
        let requested = match name {
            Some(n) if !n.trim().is_empty() => n.trim(),
            _ => {
                if self.profiles.is_empty() {
                    bail!("No hay perfiles definidos en la configuración");
                }
                let available: Vec<&str> = self.profiles.keys().map(String::as_str).collect();
                bail!(
                    "Debes especificar --profile o definir TETHER_PROFILE. Perfiles disponibles: {}",
                    available.join(", ")
                );
            }
        };

        self.profiles
            .get_key_value(requested)
            .map(|(k, v)| (k.as_str(), v))
            .with_context(|| {
                let available: Vec<&str> = self.profiles.keys().map(String::as_str).collect();
                format!(
                    "Perfil '{requested}' no encontrado. Disponibles: {}",
                    if available.is_empty() {
                        "<ninguno>".to_string()
                    } else {
                        available.join(", ")
                    }
                )
            })
    }

    /// Return `[cloud]` config or error if not configured.
    pub fn require_cloud(&self) -> Result<&CloudConfig> {
        self.cloud.as_ref().context(
            "No hay sección [cloud] configurada en tether.toml. Agrega [cloud] para gestionar instancias.",
        )
    }

    /// Return `[agent]` config or error if not configured.
    pub fn require_agent(&self) -> Result<&AgentConfig> {
        self.agent.as_ref().context(
            "No hay sección [agent] configurada en tether.toml. Agrega [agent] para ejecutar el daemon de control.",
        )
    }
}

impl ProfileConfig {
    /// Validate profile fields and endpoints.
    pub fn validate(&self, name: &str) -> Result<()> {
        if name.trim().is_empty() {
            bail!("El nombre de perfil no puede estar vacío");
        }
        if self.ssh_host.trim().is_empty() {
            bail!("Perfil '{name}': ssh_host no puede estar vacío (usa un host/IP o 'auto')");
        }
        if self.ssh_port == 0 {
            bail!("Perfil '{name}': ssh_port debe ser >= 1");
        }
        if let Some(tp) = self.tunnel_port
            && tp == 0
        {
            bail!("Perfil '{name}': tunnel_port debe ser >= 1");
        }
        if self.tunnel_ports.contains(&0) {
            bail!("Perfil '{name}': tunnel_ports no puede contener el puerto 0");
        }
        if self.ssh_user.trim().is_empty() {
            bail!("Perfil '{name}': ssh_user no puede estar vacío");
        }
        if let Some(id) = &self.identity_file
            && id.trim().is_empty()
        {
            bail!(
                "Perfil '{name}': identity_file no puede estar vacío (omite el campo para autenticar con ssh-agent)"
            );
        }
        parse_host_port(&self.local_bind)
            .with_context(|| format!("Perfil '{name}': local_bind inválido"))?;
        parse_host_port(&self.remote_bind)
            .with_context(|| format!("Perfil '{name}': remote_bind inválido"))?;
        if self.check_interval_secs == 0 {
            bail!("Perfil '{name}': check_interval_secs debe ser >= 1");
        }
        if self.max_failures == 0 {
            bail!("Perfil '{name}': max_failures debe ser >= 1");
        }
        if self.label_prefix.trim().is_empty() {
            bail!("Perfil '{name}': label_prefix no puede estar vacío");
        }
        if let Some(cost) = self.max_cost_usd
            && cost <= 0.0
        {
            bail!("Perfil '{name}': max_cost_usd debe ser > 0");
        }
        if let Some(pc) = &self.proxy_command
            && pc.trim().is_empty()
        {
            bail!("Perfil '{name}': proxy_command no puede ser una cadena vacía");
        }
        if let Some(url) = &self.health_url {
            let trimmed = url.trim();
            if !trimmed.starts_with("http://") && !trimmed.starts_with("https://") {
                bail!("Perfil '{name}': health_url debe comenzar con http:// o https://");
            }
        }
        Ok(())
    }

    /// True if the profile operates in ephemeral mode (`cloud_ttl_hours > 0` or `auto_destroy_on_stop`).
    pub fn is_ephemeral(&self) -> bool {
        self.cloud_ttl_hours > 0 || self.auto_destroy_on_stop
    }

    /// Human-readable lifecycle mode label in Spanish.
    pub fn lifecycle_mode_label(&self) -> &'static str {
        if self.is_ephemeral() {
            "efímero"
        } else {
            "persistente"
        }
    }

    /// Ordered candidate ports for tunnel connection (`tunnel_ports` overrides `tunnel_port`, falling back to `ssh_port`).
    pub fn effective_tunnel_ports(&self) -> Vec<u16> {
        if !self.tunnel_ports.is_empty() {
            let mut dedup = Vec::with_capacity(self.tunnel_ports.len());
            for &p in &self.tunnel_ports {
                if p != 0 && !dedup.contains(&p) {
                    dedup.push(p);
                }
            }
            return dedup;
        }
        vec![self.tunnel_port.unwrap_or(self.ssh_port)]
    }

    /// Primary port that the cloud SSH daemon should listen on.
    pub fn effective_tunnel_port(&self) -> u16 {
        self.effective_tunnel_ports()
            .into_iter()
            .next()
            .unwrap_or(self.ssh_port)
    }

    /// Standardized cloud label for instance discovery and adoption.
    pub fn cloud_label(&self, profile_name: &str) -> String {
        let prefix = self.label_prefix.trim();
        let safe_profile: String = profile_name
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '-'
                }
            })
            .collect();
        format!("{prefix}-{safe_profile}")
    }

    /// Return a cloned profile with overridden `ssh_host` and `ssh_port` (used when resolving live cloud IPs).
    pub fn with_ssh_override(&self, host: String, port: u16) -> Self {
        let mut cloned = self.clone();
        cloned.ssh_host = host;
        cloned.ssh_port = port;
        cloned
    }

    /// Expand `~` in `identity_file`, or `None` to signal `ssh-agent` authentication.
    pub fn expanded_identity_file(&self) -> Result<Option<PathBuf>> {
        self.identity_file
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(expand_tilde)
            .transpose()
    }

    /// Resolve `known_hosts` path, defaulting to `~/.ssh/known_hosts`.
    pub fn expanded_known_hosts(&self) -> Result<PathBuf> {
        match &self.known_hosts_file {
            Some(path) if !path.trim().is_empty() => expand_tilde(path),
            _ => expand_tilde("~/.ssh/known_hosts"),
        }
    }

    /// Return configured `health_url` or synthesize `http://<local_bind>/`.
    pub fn effective_health_url(&self) -> String {
        if let Some(url) = &self.health_url
            && !url.trim().is_empty()
        {
            return url.trim().to_string();
        }
        format!("http://{}/", self.local_bind.trim())
    }
}

/// Parse `host:port` or `[ipv6]:port` into `(host, port)`.
pub fn parse_host_port(spec: &str) -> Result<(String, u16)> {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        bail!("Dirección vacía");
    }

    if let Some(rest) = trimmed.strip_prefix('[') {
        let Some((host, port_part)) = rest.split_once("]:") else {
            bail!("Dirección IPv6 inválida '{spec}', se esperaba [host]:puerto");
        };
        if host.is_empty() {
            bail!("Host vacío en '{spec}'");
        }
        let port: u16 = port_part
            .parse()
            .with_context(|| format!("Puerto inválido en '{spec}'"))?;
        if port == 0 {
            bail!("El puerto no puede ser 0 en '{spec}'");
        }
        return Ok((host.to_string(), port));
    }

    let Some((host, port_str)) = trimmed.rsplit_once(':') else {
        bail!("Dirección inválida '{spec}', se esperaba host:puerto");
    };
    if host.is_empty() || host.contains(':') {
        bail!("Host inválido en '{spec}' (usa [ipv6]:puerto para IPv6)");
    }
    let port: u16 = port_str
        .parse()
        .with_context(|| format!("Puerto inválido en '{spec}'"))?;
    if port == 0 {
        bail!("El puerto no puede ser 0 en '{spec}'");
    }
    Ok((host.to_string(), port))
}

/// Expand leading `~/` or `~\` using `dirs::home_dir()`.
pub fn expand_tilde(raw: &str) -> Result<PathBuf> {
    let trimmed = raw.trim();
    if trimmed == "~" {
        return dirs::home_dir().context("No se pudo determinar el directorio HOME del usuario");
    }
    if let Some(rest) = trimmed
        .strip_prefix("~/")
        .or_else(|| trimmed.strip_prefix("~\\"))
    {
        let home =
            dirs::home_dir().context("No se pudo determinar el directorio HOME del usuario")?;
        return Ok(home.join(rest));
    }
    Ok(PathBuf::from(trimmed))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_valid_v03_agent_remote_and_tunnel_ports_config() {
        let toml_str = r#"
[cloud]
provider = "vultr"
api_key_env = "TETHER_VULTR_API_KEY"
default_region = "mia"
default_plan = "vc2-1c-1gb"
default_os = "ubuntu-24.04"
ssh_key_path = "~/.ssh/id_ed25519.pub"

[agent]
listen = "127.0.0.1:9010"
control_port = 9010
token_env = "TETHER_AGENT_TOKEN"
ssh_host = "203.0.113.10"
ssh_port = 22
ssh_user = "root"
identity_file = "~/.ssh/id_ed25519"
profiles = ["lab-http"]
allow_remote_destroy = false
name = "endpoint-c"

[remote_endpoints.legacy-c]
ssh_host = "203.0.113.10"
ssh_port = 22
ssh_user = "root"
identity_file = "~/.ssh/id_ed25519"
control_port = 9010
token_env = "TETHER_AGENT_TOKEN"

[endpoints.endpoint-c]
vps_host = "203.0.113.10"
vps_port = 8080
vps_user = "root"
identity_file = "~/.ssh/id_ed25519"
control_port = 9010
token_env = "TETHER_AGENT_TOKEN"

[profiles.lab-http]
mode = "local"
ssh_host = "auto"
ssh_port = 22
tunnel_ports = [8080, 443, 80, 8443, 2222]
ssh_user = "root"
identity_file = "~/.ssh/id_ed25519"
local_bind = "127.0.0.1:8080"
remote_bind = "127.0.0.1:9000"
health_url = "http://127.0.0.1:8080/login.php"
check_interval_secs = 20
max_failures = 3
keepalive_jitter_secs = 3
proxy_command = "nc -X connect -x 127.0.0.1:3128 %h %p"
cloud_ttl_hours = 48
auto_destroy_on_stop = false
label_prefix = "tether"
remote_agent = "endpoint-c"
max_cost_usd = 2.00

[profiles.agent-only]
mode = "reverse"
ssh_host = "203.0.113.10"
ssh_user = "audit"
local_bind = "127.0.0.1:8000"
remote_bind = "127.0.0.1:18000"
"#;
        let cfg: Config = toml::from_str(toml_str).expect("valid v0.3 config");
        cfg.validate().unwrap();

        let agent = cfg.require_agent().unwrap();
        assert_eq!(agent.control_port, 9010);
        assert_eq!(agent.effective_name(), "endpoint-c");
        assert!(!agent.allow_remote_destroy);

        let (_, p1) = cfg.get_profile(Some("lab-http")).unwrap();
        assert_eq!(p1.effective_tunnel_ports(), vec![8080, 443, 80, 8443, 2222]);
        assert_eq!(p1.effective_tunnel_port(), 8080);
        assert_eq!(p1.max_cost_usd, Some(2.0));
        assert_eq!(p1.keepalive_jitter_secs, 3);
        assert!(p1.proxy_command.is_some());
        assert_eq!(p1.remote_agent.as_deref(), Some("endpoint-c"));
        assert!(cfg.endpoints.contains_key("endpoint-c"));

        let (_, p2) = cfg.get_profile(Some("agent-only")).unwrap();
        assert!(p2.expanded_identity_file().unwrap().is_none());
    }

    #[test]
    fn reject_unknown_password_and_api_key_fields() {
        let toml_pw = r#"
[profiles.bad]
mode = "local"
ssh_host = "203.0.113.10"
ssh_user = "audit"
identity_file = "~/.ssh/id_ed25519"
password = "secret"
local_bind = "127.0.0.1:8080"
remote_bind = "127.0.0.1:9000"
"#;
        assert!(toml::from_str::<Config>(toml_pw).is_err());

        let toml_key = r#"
[cloud]
provider = "vultr"
api_key = "NEVER_STORE_IN_TOML"
"#;
        assert!(toml::from_str::<Config>(toml_key).is_err());
    }

    #[test]
    fn parse_host_port_ipv4_and_ipv6() {
        assert_eq!(
            parse_host_port("127.0.0.1:8080").unwrap(),
            ("127.0.0.1".to_string(), 8080)
        );
        assert_eq!(
            parse_host_port("[::1]:9000").unwrap(),
            ("::1".to_string(), 9000)
        );
        assert!(parse_host_port("127.0.0.1").is_err());
        assert!(parse_host_port("127.0.0.1:0").is_err());
    }

    #[test]
    fn tilde_expansion_uses_home_dir() {
        let expanded = expand_tilde("~/.ssh/id_ed25519").unwrap();
        assert!(expanded.ends_with(".ssh/id_ed25519") || expanded.ends_with(".ssh\\id_ed25519"));
        assert!(!expanded.to_string_lossy().starts_with('~'));
    }

    #[test]
    fn validates_diag_remote_admin_allowlist_and_hostname_local_bind() {
        let valid_toml = r#"
[diag]
enabled = true
on_fail = true
max_snapshots = 5
interval_secs = 60
include_system_info = true
max_snapshot_bytes = 262144

[agent]
listen = "127.0.0.1:9010"
control_port = 9010
token_env = "TETHER_AGENT_TOKEN"
ssh_host = "203.0.113.10"
allow_remote_admin = true
remote_admin_allowlist = ["local_bind", "health_url", "tunnel_ports"]
audit_log = true
profiles = ["sede"]

[profiles.sede]
mode = "reverse"
ssh_host = "203.0.113.10"
ssh_port = 8080
ssh_user = "root"
local_bind = "eliseo.defensoria.gov.co:80"
remote_bind = "127.0.0.1:9000"
"#;
        let cfg: Config = toml::from_str(valid_toml).unwrap();
        cfg.validate().unwrap();
        assert_eq!(cfg.diag.max_snapshots, 5);
        assert!(cfg.agent.as_ref().unwrap().allow_remote_admin);
        assert!(cfg.agent.as_ref().unwrap().audit_log);

        let bad_allowlist = r#"
[agent]
listen = "127.0.0.1:9010"
control_port = 9010
ssh_host = "203.0.113.10"
remote_admin_allowlist = ["local_bind", "identity_file"]
"#;
        let bad_cfg: Config = toml::from_str(bad_allowlist).unwrap();
        assert!(bad_cfg.validate().is_err());
    }

    #[test]
    fn agent_effective_tunnel_ports_supports_explicit_list_and_profile_inheritance() {
        let explicit_toml = r#"
[agent]
listen = "127.0.0.1:9010"
control_port = 9010
ssh_host = "203.0.113.10"
ssh_port = 8080
tunnel_ports = [443, 8080, 22]
profiles = ["sede"]

[profiles.sede]
mode = "reverse"
ssh_host = "203.0.113.10"
ssh_port = 8080
ssh_user = "root"
local_bind = "198.51.100.20:80"
remote_bind = "127.0.0.1:9000"
"#;
        let explicit_cfg: Config = toml::from_str(explicit_toml).unwrap();
        explicit_cfg.validate().unwrap();
        assert_eq!(
            explicit_cfg
                .agent
                .as_ref()
                .unwrap()
                .effective_tunnel_ports(&explicit_cfg.profiles),
            vec![443, 8080, 22]
        );

        let inherited_toml = r#"
[agent]
listen = "127.0.0.1:9010"
control_port = 9010
ssh_host = "203.0.113.10"
ssh_port = 8080
profiles = ["sede"]

[profiles.sede]
mode = "reverse"
ssh_host = "203.0.113.10"
ssh_port = 8080
tunnel_ports = [8080, 443, 22]
ssh_user = "root"
local_bind = "198.51.100.20:80"
remote_bind = "127.0.0.1:9000"
"#;
        let inherited_cfg: Config = toml::from_str(inherited_toml).unwrap();
        assert_eq!(
            inherited_cfg
                .agent
                .as_ref()
                .unwrap()
                .effective_tunnel_ports(&inherited_cfg.profiles),
            vec![8080, 443, 22]
        );

        let zero_port = r#"
[agent]
listen = "127.0.0.1:9010"
ssh_host = "203.0.113.10"
tunnel_ports = [443, 0]
"#;
        assert!(toml::from_str::<Config>(zero_port).unwrap().validate().is_err());
    }
}
