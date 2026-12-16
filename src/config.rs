use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

/// Top-level `tether.toml` configuration.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default)]
    pub cloud: Option<CloudConfig>,
    #[serde(default)]
    pub profiles: BTreeMap<String, ProfileConfig>,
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
        if self.provider.trim().to_ascii_lowercase() != "vultr" {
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
    pub ssh_user: String,
    pub identity_file: String,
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
        if let Some(cloud) = &cfg.cloud {
            cloud.validate()?;
        }
        for (name, profile) in &cfg.profiles {
            profile.validate(name)?;
        }
        Ok(cfg)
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
        if self.ssh_user.trim().is_empty() {
            bail!("Perfil '{name}': ssh_user no puede estar vacío");
        }
        if self.identity_file.trim().is_empty() {
            bail!("Perfil '{name}': identity_file es obligatorio (no se permite contraseña)");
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

    /// Port that the cloud SSH daemon should listen on (`tunnel_port` or `ssh_port`).
    pub fn effective_tunnel_port(&self) -> u16 {
        self.tunnel_port.unwrap_or(self.ssh_port)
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

    /// Expand `~` in `identity_file`.
    pub fn expanded_identity_file(&self) -> Result<PathBuf> {
        expand_tilde(&self.identity_file)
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
    fn parse_valid_multi_profile_and_cloud_config() {
        let toml_str = r#"
[cloud]
provider = "vultr"
api_key_env = "TETHER_VULTR_API_KEY"
default_region = "mia"
default_plan = "vc2-1c-1gb"
default_os = "ubuntu-24.04"
ssh_key_path = "~/.ssh/id_ed25519.pub"

[profiles.lab-http]
mode = "local"
ssh_host = "203.0.113.10"
ssh_port = 22
tunnel_port = 8080
ssh_user = "audit"
identity_file = "~/.ssh/id_ed25519"
local_bind = "127.0.0.1:8080"
remote_bind = "127.0.0.1:9000"
health_url = "http://127.0.0.1:8080/login.php"
check_interval_secs = 20
max_failures = 3
cloud_ttl_hours = 48
auto_destroy_on_stop = false
label_prefix = "tether"

[profiles.lab-ethernet]
mode = "reverse"
ssh_host = "mi-equipo.duckdns.org"
ssh_port = 8080
tunnel_port = 8080
ssh_user = "root"
identity_file = "~/.ssh/id_ed25519"
local_bind = "127.0.0.1:8080"
remote_bind = "127.0.0.1:9000"
health_url = "http://127.0.0.1:8080/login.php"
check_interval_secs = 20
max_failures = 3
cloud_ttl_hours = 0
auto_destroy_on_stop = false
"#;
        let cfg: Config = toml::from_str(toml_str).expect("valid config");
        let cloud = cfg.require_cloud().unwrap();
        cloud.validate().unwrap();
        assert_eq!(cloud.provider, "vultr");
        assert_eq!(cloud.default_region, "mia");

        let (name, p1) = cfg.get_profile(Some("lab-http")).unwrap();
        assert_eq!(name, "lab-http");
        assert_eq!(p1.mode, TunnelMode::Local);
        assert_eq!(p1.backend, SshBackend::Russh);
        assert!(p1.is_ephemeral());
        assert_eq!(p1.lifecycle_mode_label(), "efímero");
        assert_eq!(p1.effective_tunnel_port(), 8080);
        assert_eq!(p1.cloud_label(name), "tether-lab-http");
        p1.validate(name).unwrap();

        let (name2, p2) = cfg.get_profile(Some("lab-ethernet")).unwrap();
        assert_eq!(p2.mode, TunnelMode::Reverse);
        assert!(!p2.is_ephemeral());
        assert_eq!(p2.lifecycle_mode_label(), "persistente");
        assert_eq!(p2.cloud_ttl_hours, 0);
        p2.validate(name2).unwrap();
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
}
