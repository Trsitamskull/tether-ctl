use std::fs::{self, OpenOptions};
use std::io::{IsTerminal as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, Result, bail};
use serde::Serialize;

use crate::config::{
    Config, EndpointConfig, ProfileConfig, SshBackend, TunnelMode, expand_tilde, parse_host_port,
};
use crate::health::sanitize_text;
use crate::remote::{call_remote_rpc_with_token, resolve_remote_target};
use crate::rpc::AGENT_TOKEN_FILE_ENV;
use crate::service::{
    DEFAULT_STANDARD_SERVICE_NAME, ServiceKind, ServiceSpec,
    cleanup_conflicting_agent_profile_services, install_service_spec, service_exists_with_name,
    validate_service_name,
};
use crate::supervisor::run_doctor;

/// Input options for `tetherctl setup`.
#[derive(Debug, Clone)]
pub struct SetupArgs {
    pub config_path: PathBuf,
    pub profile: Option<String>,
    pub token: Option<String>,
    pub token_file: Option<PathBuf>,
    pub key_from: Option<PathBuf>,
    pub system: bool,
    pub standard_paths: bool,
    pub service_name: Option<String>,
    pub force: bool,
    pub yes: bool,
    pub json: bool,
}

/// Input options for `tetherctl setup-controller`.
#[derive(Debug, Clone)]
pub struct SetupControllerArgs {
    pub config_path: PathBuf,
    pub endpoint: String,
    pub vps: String,
    pub vps_user: String,
    pub identity: String,
    pub known_hosts: Option<String>,
    pub control_port: u16,
    pub token: Option<String>,
    pub token_file: Option<PathBuf>,
    pub local_bind: String,
    pub remote_bind: String,
    pub health_url: Option<String>,
    pub remote_agent: Option<String>,
    pub web_only: bool,
    pub install_service: bool,
    pub system: bool,
    pub yes: bool,
    pub json: bool,
}

/// Planned service installation target chosen from `[agent].profiles`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlannedServiceTarget {
    Agent { cleaned_profiles: Vec<String> },
    Profile(String),
}

#[derive(Debug, Serialize)]
struct SetupReport {
    ok: bool,
    config: String,
    profile: String,
    service_target: String,
    service_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    data_dir: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    key_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    known_hosts_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    token_file: Option<String>,
    removed_duplicate_services: Vec<String>,
    actions: Vec<String>,
    doctor_ok: bool,
    verify_command: String,
    next_commands: Vec<String>,
}

/// Decide whether `setup` / `up --system` should install `--agent` or `--profile <p>`.
pub fn plan_setup_service(
    cfg: &Config,
    profile: Option<&str>,
) -> Result<(String, PlannedServiceTarget)> {
    let (target_name, _) = cfg.get_profile(profile)?;
    if let Some(agent) = cfg.agent.as_ref()
        && agent.profiles.iter().any(|p| p == target_name)
    {
        return Ok((
            target_name.to_string(),
            PlannedServiceTarget::Agent {
                cleaned_profiles: agent.profiles.clone(),
            },
        ));
    }
    Ok((
        target_name.to_string(),
        PlannedServiceTarget::Profile(target_name.to_string()),
    ))
}

fn resolve_setup_token(
    token: Option<&str>,
    token_file: Option<&Path>,
    token_env: &str,
) -> Result<Option<String>> {
    if let Some(raw) = token.map(str::trim).filter(|s| !s.is_empty()) {
        return Ok(Some(raw.to_string()));
    }
    if let Some(path) = token_file {
        let content = fs::read_to_string(path).with_context(|| {
            format!("No se pudo leer el archivo de token {}", path.display())
        })?;
        let trimmed = content.trim();
        if trimmed.is_empty() {
            bail!("El archivo de token {} está vacío", path.display());
        }
        return Ok(Some(trimmed.to_string()));
    }
    if let Ok(existing) = std::env::var(token_env) {
        let trimmed = existing.trim();
        if !trimmed.is_empty() {
            return Ok(Some(trimmed.to_string()));
        }
    }
    let file_env_val = std::env::var(format!("{token_env}_FILE"))
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| std::env::var(AGENT_TOKEN_FILE_ENV).ok());
    if let Some(raw_path) = file_env_val.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let expanded = expand_tilde(raw_path)?;
        let content = fs::read_to_string(&expanded).with_context(|| {
            format!(
                "No se pudo leer el archivo de token en {} ({})",
                AGENT_TOKEN_FILE_ENV,
                expanded.display()
            )
        })?;
        let trimmed = content.trim();
        if trimmed.is_empty() {
            bail!("El archivo de token {} está vacío", expanded.display());
        }
        return Ok(Some(trimmed.to_string()));
    }
    Ok(None)
}

fn collect_identity_targets(cfg: &Config, profile_name: &str) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Some(prof) = cfg.profiles.get(profile_name)
        && let Ok(Some(p)) = prof.expanded_identity_file()
    {
        paths.push(p);
    }
    if let Some(ag) = cfg.agent.as_ref()
        && let Ok(Some(p)) = ag.expanded_identity_file()
        && !paths.contains(&p)
    {
        paths.push(p);
    }
    paths
}

fn collect_known_hosts_targets(cfg: &Config, profile_name: &str) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Some(prof) = cfg.profiles.get(profile_name)
        && let Ok(p) = prof.expanded_known_hosts()
    {
        paths.push(p);
    }
    if let Some(ag) = cfg.agent.as_ref()
        && let Ok(p) = ag.expanded_known_hosts()
        && !paths.contains(&p)
    {
        paths.push(p);
    }
    paths
}

fn apply_private_key_permissions(path: &Path, _system: bool) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600)).with_context(|| {
            format!("No se pudieron aplicar permisos 0600 en {}", path.display())
        })?;
    }
    #[cfg(windows)]
    {
        let user = std::env::var("USERNAME").unwrap_or_else(|_| "Users".to_string());
        let user_grant = format!("{user}:(R)");
        let out = std::process::Command::new("icacls")
            .arg(path)
            .arg("/inheritance:r")
            .arg("/grant:r")
            .arg("SYSTEM:(R)")
            .arg(&user_grant)
            .output()
            .with_context(|| format!("No se pudo ejecutar icacls sobre {}", path.display()))?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr);
            let stdout = String::from_utf8_lossy(&out.stdout);
            bail!(
                "icacls falló sobre {}: {} {}",
                path.display(),
                stderr.trim(),
                stdout.trim()
            );
        }
    }
    Ok(())
}

/// Idempotently create directories, copy SSH identity key if supplied, enforce ACLs,
/// and touch `known_hosts` if missing.
pub fn prepare_setup_files(
    config_path: &Path,
    cfg: &Config,
    profile_name: &str,
    key_from: Option<&Path>,
    system: bool,
) -> Result<Vec<String>> {
    let mut actions = Vec::new();
    let cfg_dir = config_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(cfg_dir)
        .with_context(|| format!("No se pudo crear directorio {}", cfg_dir.display()))?;

    let keys_dir = cfg_dir.join("keys");
    if !keys_dir.exists() {
        fs::create_dir_all(&keys_dir)
            .with_context(|| format!("No se pudo crear directorio {}", keys_dir.display()))?;
        actions.push(format!("Directorio creado: {}", keys_dir.display()));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&keys_dir, fs::Permissions::from_mode(0o700));
    }

    let mut key_targets = collect_identity_targets(cfg, profile_name);
    if key_targets.is_empty() && key_from.is_some() {
        key_targets.push(keys_dir.join("id_ed25519"));
    }

    if let Some(src_key) = key_from {
        if !src_key.exists() {
            bail!(
                "La llave SSH origen no existe: {}",
                src_key.display()
            );
        }
        for dest in &key_targets {
            if let Some(parent) = dest.parent() {
                fs::create_dir_all(parent)?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
                }
            }
            if src_key != dest {
                fs::copy(src_key, dest).with_context(|| {
                    format!(
                        "No se pudo copiar llave desde {} hacia {}",
                        src_key.display(),
                        dest.display()
                    )
                })?;
                actions.push(format!("Llave privada instalada en: {}", dest.display()));
            }
            let src_pub = src_key.with_extension("pub");
            let dst_pub = dest.with_extension("pub");
            if src_pub.exists() && src_pub != dst_pub {
                let _ = fs::copy(&src_pub, &dst_pub);
            }
            apply_private_key_permissions(dest, system)?;
            actions.push(format!("Permisos estrictos aplicados en: {}", dest.display()));
        }
    } else {
        for dest in &key_targets {
            if dest.exists() {
                apply_private_key_permissions(dest, system)?;
                actions.push(format!("Permisos verificados en: {}", dest.display()));
            }
        }
    }

    for kh in collect_known_hosts_targets(cfg, profile_name) {
        if let Some(parent) = kh.parent() {
            fs::create_dir_all(parent)?;
        }
        if !kh.exists() {
            OpenOptions::new()
                .create(true)
                .append(true)
                .open(&kh)
                .with_context(|| format!("No se pudo inicializar known_hosts en {}", kh.display()))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(&kh, fs::Permissions::from_mode(0o644));
            }
            actions.push(format!("known_hosts inicializado: {}", kh.display()));
        }
    }

    Ok(actions)
}

fn apply_strict_secret_acl(path: &Path, system: bool) -> Result<()> {
    #[cfg(unix)]
    {
        let _ = system;
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600)).with_context(|| {
            format!("No se pudieron aplicar permisos 0600 en {}", path.display())
        })?;
    }
    #[cfg(windows)]
    {
        let mut cmd = std::process::Command::new("icacls");
        cmd.arg(path).arg("/inheritance:r").arg("/grant:r").arg("SYSTEM:(F)");
        if system {
            cmd.arg("Administrators:(F)");
        } else {
            let user = std::env::var("USERNAME").unwrap_or_else(|_| "Administrators".to_string());
            cmd.arg(format!("{user}:(F)"));
        }
        let out = cmd
            .output()
            .with_context(|| format!("No se pudo ejecutar icacls sobre {}", path.display()))?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr);
            let stdout = String::from_utf8_lossy(&out.stdout);
            bail!(
                "icacls falló sobre {}: {} {}",
                path.display(),
                stderr.trim(),
                stdout.trim()
            );
        }
    }
    Ok(())
}

/// Resolve the OS-standard base directory for `--standard-paths`:
/// - Linux `--system`: `/var/lib/<service-name>`
/// - Windows `--system`: `C:\ProgramData\<service-name>`
/// - User scope fallback: OS local data dir `<service-name>`
pub fn standard_paths_base_dir(service_name: &str, system: bool) -> PathBuf {
    #[cfg(target_os = "linux")]
    if system {
        return PathBuf::from("/var/lib").join(service_name);
    }
    #[cfg(target_os = "windows")]
    if system {
        return PathBuf::from(r"C:\ProgramData").join(service_name);
    }
    let _ = system;
    dirs::data_local_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join(service_name)
}

/// Apply `--standard-paths` operational defaults (`keepalive_jitter_secs = 15`,
/// `check_interval_secs = 60`, `tunnel_ports = [443, 8080, 22]`) only where the
/// source TOML did not override them, and rewrite `identity_file` / `known_hosts_file`
/// to the standard data directory.
pub fn apply_standard_paths_defaults(
    cfg: &mut Config,
    raw_toml: &str,
    data_dir: &Path,
    has_key_from: bool,
) -> Result<()> {
    let parsed_doc: Option<toml::Value> = toml::from_str(raw_toml).ok();
    let profiles_tbl = parsed_doc
        .as_ref()
        .and_then(|v| v.get("profiles"))
        .and_then(|v| v.as_table());

    let std_key = data_dir.join("keys").join("id_ed25519");
    let std_key_str = std_key.to_string_lossy().into_owned();
    let std_kh_str = data_dir.join("known_hosts").to_string_lossy().into_owned();

    for (name, prof) in cfg.profiles.iter_mut() {
        let prof_tbl = profiles_tbl
            .and_then(|t| t.get(name))
            .and_then(|v| v.as_table());

        if prof_tbl.is_none_or(|t| !t.contains_key("keepalive_jitter_secs")) {
            prof.keepalive_jitter_secs = 15;
        }
        if prof_tbl.is_none_or(|t| !t.contains_key("check_interval_secs")) {
            prof.check_interval_secs = 60;
        }
        if prof_tbl.is_none_or(|t| !t.contains_key("tunnel_ports") && !t.contains_key("tunnel_port"))
        {
            prof.tunnel_ports = vec![443, 8080, 22];
        }
        if prof.identity_file.is_some() || has_key_from {
            prof.identity_file = Some(std_key_str.clone());
        }
        prof.known_hosts_file = Some(std_kh_str.clone());
    }

    if let Some(ag) = cfg.agent.as_mut() {
        if ag.identity_file.is_some() || has_key_from {
            ag.identity_file = Some(std_key_str);
        }
        ag.known_hosts_file = Some(std_kh_str);
    }

    cfg.validate()?;
    Ok(())
}

/// Inputs for `prepare_standard_paths_layout`.
pub struct StandardPathsOptions<'a> {
    pub source_config_path: &'a Path,
    pub data_dir: &'a Path,
    pub service_name: &'a str,
    pub profile_name: &'a str,
    pub key_from: Option<&'a Path>,
    pub token: Option<&'a str>,
    pub force: bool,
    pub system: bool,
}

/// Output paths produced by `prepare_standard_paths_layout`.
#[derive(Debug, Clone)]
pub struct StandardPathsResult {
    pub config: Config,
    pub config_path: PathBuf,
    pub key_path: PathBuf,
    pub known_hosts_path: PathBuf,
    pub token_file_path: Option<PathBuf>,
    pub actions: Vec<String>,
}

/// Idempotently install `tether.toml`, private key, `known_hosts`, `agent.token`, and
/// FHS/ProgramData subdirectories under `opts.data_dir` with strict permissions.
/// Refuses to overwrite non-empty foreign files unless `opts.force` is true.
pub fn prepare_standard_paths_layout(opts: StandardPathsOptions<'_>) -> Result<StandardPathsResult> {
    let mut actions = Vec::new();
    let managed_marker = opts.data_dir.join(".tetherctl-managed");

    if !opts.force && !managed_marker.exists() && opts.data_dir.exists() {
        let has_foreign_cfg = opts.data_dir.join("tether.toml").exists();
        let has_entries = fs::read_dir(opts.data_dir)
            .map(|mut it| it.next().is_some())
            .unwrap_or(false);
        if has_foreign_cfg || has_entries {
            bail!(
                "La ruta destino '{}' ya contiene archivos ajenos a una instalación gestionada. Usa --force para sobrescribir o especifica otro --service-name.",
                opts.data_dir.display()
            );
        }
    }

    let raw_toml = fs::read_to_string(opts.source_config_path).with_context(|| {
        format!(
            "No se pudo leer la configuración origen {}",
            opts.source_config_path.display()
        )
    })?;
    let mut cfg = Config::load(opts.source_config_path)?;

    let orig_identity = cfg
        .profiles
        .get(opts.profile_name)
        .and_then(|p| p.expanded_identity_file().ok().flatten())
        .or_else(|| {
            cfg.agent
                .as_ref()
                .and_then(|a| a.expanded_identity_file().ok().flatten())
        });
    let orig_known_hosts = cfg
        .profiles
        .get(opts.profile_name)
        .and_then(|p| p.expanded_known_hosts().ok())
        .or_else(|| cfg.agent.as_ref().and_then(|a| a.expanded_known_hosts().ok()));

    let keys_dir = opts.data_dir.join("keys");
    let state_dir = opts.data_dir.join("state");
    let logs_dir = opts.data_dir.join("logs");
    for dir in [opts.data_dir, &keys_dir, &state_dir, &logs_dir] {
        let created = !dir.exists();
        fs::create_dir_all(dir)
            .with_context(|| format!("No se pudo crear directorio {}", dir.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
        }
        if created {
            actions.push(format!("Directorio estándar creado: {}", dir.display()));
        }
    }

    let dest_key = keys_dir.join("id_ed25519");
    let effective_src_key = opts.key_from.map(Path::to_path_buf).or_else(|| {
        orig_identity.filter(|p| p.exists() && *p != dest_key && (!dest_key.exists() || opts.force))
    });

    if let Some(src_key) = effective_src_key {
        if !src_key.exists() {
            bail!("La llave SSH origen no existe: {}", src_key.display());
        }
        if src_key != dest_key {
            fs::copy(&src_key, &dest_key).with_context(|| {
                format!(
                    "No se pudo copiar llave desde {} hacia {}",
                    src_key.display(),
                    dest_key.display()
                )
            })?;
            actions.push(format!("Llave privada instalada en: {}", dest_key.display()));
        }
        let src_pub = src_key.with_extension("pub");
        let dst_pub = dest_key.with_extension("pub");
        if src_pub.exists() && src_pub != dst_pub {
            let _ = fs::copy(&src_pub, &dst_pub);
        }
    }
    if dest_key.exists() {
        apply_private_key_permissions(&dest_key, opts.system)?;
        actions.push(format!("Permisos estrictos aplicados en: {}", dest_key.display()));
    }

    let dest_kh = opts.data_dir.join("known_hosts");
    if let Some(src_kh) = orig_known_hosts
        && src_kh.exists()
        && src_kh != dest_kh
        && (!dest_kh.exists() || opts.force)
    {
        fs::copy(&src_kh, &dest_kh)?;
        actions.push(format!("known_hosts copiado a: {}", dest_kh.display()));
    } else if !dest_kh.exists() {
        OpenOptions::new()
            .create(true)
            .append(true)
            .open(&dest_kh)
            .with_context(|| format!("No se pudo inicializar known_hosts en {}", dest_kh.display()))?;
        actions.push(format!("known_hosts inicializado: {}", dest_kh.display()));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&dest_kh, fs::Permissions::from_mode(0o644));
    }

    apply_standard_paths_defaults(
        &mut cfg,
        &raw_toml,
        opts.data_dir,
        opts.key_from.is_some() || dest_key.exists(),
    )?;

    let dest_cfg = opts.data_dir.join("tether.toml");
    cfg.save(&dest_cfg)?;
    apply_strict_secret_acl(&dest_cfg, opts.system)?;
    actions.push(format!("Configuración guardada (ACL estricta) en: {}", dest_cfg.display()));

    let dest_token = opts.data_dir.join("agent.token");
    let token_file_path = if let Some(tok) = opts.token.map(str::trim).filter(|s| !s.is_empty()) {
        let tmp_tok = dest_token.with_extension("token.tmp");
        fs::write(&tmp_tok, format!("{tok}\n"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&tmp_tok, fs::Permissions::from_mode(0o600))?;
        }
        #[cfg(windows)]
        if dest_token.exists() {
            let _ = fs::remove_file(&dest_token);
        }
        fs::rename(&tmp_tok, &dest_token)?;
        apply_strict_secret_acl(&dest_token, opts.system)?;
        actions.push(format!("Token persistido en archivo con ACL estricta: {}", dest_token.display()));
        Some(dest_token)
    } else if dest_token.exists() {
        apply_strict_secret_acl(&dest_token, opts.system)?;
        actions.push(format!("Archivo de token previo verificado: {}", dest_token.display()));
        Some(dest_token)
    } else {
        None
    };

    let marker_tmp = managed_marker.with_extension("tmp");
    fs::write(
        &marker_tmp,
        format!(
            "service_name={}\nversion={}\n",
            opts.service_name,
            env!("CARGO_PKG_VERSION")
        ),
    )?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&marker_tmp, fs::Permissions::from_mode(0o600))?;
    }
    #[cfg(windows)]
    if managed_marker.exists() {
        let _ = fs::remove_file(&managed_marker);
    }
    fs::rename(&marker_tmp, &managed_marker)?;

    Ok(StandardPathsResult {
        config: cfg,
        config_path: dest_cfg,
        key_path: dest_key,
        known_hosts_path: dest_kh,
        token_file_path,
        actions,
    })
}

/// Options for `persist_agent_env_vars`.
pub struct EnvPersistOptions<'a> {
    pub config_path: &'a Path,
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub service_name: &'a str,
    pub data_dir: Option<&'a Path>,
    pub token_file_path: Option<&'a Path>,
    pub token_env: &'a str,
    pub token: Option<&'a str>,
    pub system: bool,
}

/// Persist `TETHER_CONFIG` and agent token settings (`TETHER_AGENT_TOKEN_FILE` in `--standard-paths`
/// or `TETHER_AGENT_TOKEN` otherwise) into OS service configuration without embedding secrets in TOML.
pub fn persist_agent_env_vars(opts: EnvPersistOptions<'_>) -> Result<Vec<String>> {
    let mut actions = Vec::new();
    let abs_cfg = fs::canonicalize(opts.config_path).unwrap_or_else(|_| opts.config_path.to_path_buf());

    #[cfg(target_os = "linux")]
    {
        let unit_base = opts.service_name.strip_suffix(".service").unwrap_or(opts.service_name);
        let dropin_dir = if opts.system {
            PathBuf::from(format!("/etc/systemd/system/{unit_base}.service.d"))
        } else {
            dirs::config_dir()
                .unwrap_or_else(|| PathBuf::from(".config"))
                .join(format!("systemd/user/{unit_base}.service.d"))
        };
        if fs::create_dir_all(&dropin_dir).is_ok() {
            let override_path = dropin_dir.join("override.conf");
            let mut body = format!("[Service]\nEnvironment=\"TETHER_CONFIG={}\"\n", abs_cfg.display());
            if let Some(dir) = opts.data_dir {
                body.push_str(&format!("Environment=\"TETHER_DATA_DIR={}\"\n", dir.display()));
            }
            if let Some(tf) = opts.token_file_path {
                body.push_str(&format!("Environment=\"{AGENT_TOKEN_FILE_ENV}={}\"\n", tf.display()));
            } else if let Some(tok) = opts.token {
                body.push_str(&format!("Environment=\"{}={tok}\"\n", opts.token_env));
            }
            fs::write(&override_path, body).with_context(|| {
                format!(
                    "No se pudo escribir drop-in systemd {}",
                    override_path.display()
                )
            })?;
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&override_path, fs::Permissions::from_mode(0o600))?;
            actions.push(format!(
                "Variables systemd guardadas (0600) en: {}",
                override_path.display()
            ));
        }
    }

    #[cfg(target_os = "windows")]
    {
        let scope = if opts.system { "Machine" } else { "User" };
        let cfg_str = abs_cfg.to_string_lossy().to_string();
        let mut cmd = std::process::Command::new("powershell.exe");
        cmd.args([
            "-NoProfile",
            "-Command",
            "[Environment]::SetEnvironmentVariable('TETHER_CONFIG', $env:__TETHER_SETUP_CFG, $env:__TETHER_SETUP_SCOPE); if ($env:__TETHER_SETUP_DATA_DIR) { [Environment]::SetEnvironmentVariable('TETHER_DATA_DIR', $env:__TETHER_SETUP_DATA_DIR, $env:__TETHER_SETUP_SCOPE) }; if ($env:__TETHER_SETUP_TOK_FILE) { [Environment]::SetEnvironmentVariable($env:__TETHER_SETUP_TOK_FILE_ENV, $env:__TETHER_SETUP_TOK_FILE, $env:__TETHER_SETUP_SCOPE) } elseif ($env:__TETHER_SETUP_TOK) { [Environment]::SetEnvironmentVariable($env:__TETHER_SETUP_TOK_ENV, $env:__TETHER_SETUP_TOK, $env:__TETHER_SETUP_SCOPE) }",
        ]);
        cmd.env("__TETHER_SETUP_CFG", &cfg_str);
        cmd.env("__TETHER_SETUP_SCOPE", scope);
        cmd.env("__TETHER_SETUP_TOK_ENV", opts.token_env);
        cmd.env("__TETHER_SETUP_TOK_FILE_ENV", AGENT_TOKEN_FILE_ENV);
        if let Some(dir) = opts.data_dir {
            cmd.env("__TETHER_SETUP_DATA_DIR", dir.to_string_lossy().as_ref());
        }
        if let Some(tf) = opts.token_file_path {
            cmd.env("__TETHER_SETUP_TOK_FILE", tf.to_string_lossy().as_ref());
        } else if let Some(tok) = opts.token {
            cmd.env("__TETHER_SETUP_TOK", tok);
        }
        let out = cmd
            .output()
            .context("No se pudo persistir variables de entorno en Windows")?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr);
            bail!("Error guardando variables de entorno ({scope}): {}", stderr.trim());
        }
        actions.push(format!("TETHER_CONFIG persistido en ámbito {scope}"));
        if opts.data_dir.is_some() {
            actions.push(format!("TETHER_DATA_DIR persistido en ámbito {scope}"));
        }
        if opts.token_file_path.is_some() {
            actions.push(format!("{AGENT_TOKEN_FILE_ENV} persistido en ámbito {scope}"));
        } else if opts.token.is_some() {
            actions.push(format!("{} persistido en ámbito {scope}", opts.token_env));
        }

        if opts.system && let Some(dir) = opts.data_dir.or_else(|| abs_cfg.parent()) {
            let dir_str = dir.to_string_lossy().to_string();
            let _ = std::process::Command::new("powershell.exe")
                .args([
                    "-NoProfile",
                    "-Command",
                    "if (Get-Command Add-MpPreference -ErrorAction SilentlyContinue) { Add-MpPreference -ExclusionPath $env:__TETHER_SETUP_DIR }",
                ])
                .env("__TETHER_SETUP_DIR", &dir_str)
                .output();
            actions.push(format!("Exclusión Defender solicitada para: {dir_str}"));
        }
    }

    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    {
        let _ = (abs_cfg, opts);
    }

    Ok(actions)
}

fn prompt_confirm(prompt: &str) -> Result<()> {
    eprint!("{prompt} [s/N]: ");
    std::io::stderr().flush()?;
    let mut buf = String::new();
    std::io::stdin().read_line(&mut buf)?;
    let trimmed = buf.trim().to_ascii_lowercase();
    if matches!(trimmed.as_str(), "s" | "si" | "sí" | "y" | "yes") {
        Ok(())
    } else {
        bail!("Operación cancelada por el usuario");
    }
}

/// Complete idempotent endpoint setup from a `tether.toml` file.
pub async fn run_setup(args: SetupArgs) -> Result<ExitCode> {
    if !args.config_path.exists() {
        bail!(
            "No existe configuración en '{}'. Crea una con `tetherctl init --out {}` o copia `tether.toml.example` antes de ejecutar `setup`.",
            args.config_path.display(),
            args.config_path.display()
        );
    }

    let source_cfg = Config::load(&args.config_path)?;
    let (profile_name, target) = plan_setup_service(&source_cfg, args.profile.as_deref())?;
    let validated_service_name = match args.service_name.as_deref() {
        Some(raw) => Some(validate_service_name(raw).map_err(|e| anyhow::anyhow!(e))?),
        None => None,
    };

    if args.system && !args.yes && std::io::stdin().is_terminal() {
        prompt_confirm(&format!(
            "¿Aplicar setup del sistema para '{profile_name}' (llaves, variables y servicio OS)?"
        ))?;
    }
    let token_env = source_cfg
        .agent
        .as_ref()
        .map(|a| a.token_env.clone())
        .unwrap_or_else(|| "TETHER_AGENT_TOKEN".to_string());
    let resolved_token =
        resolve_setup_token(args.token.as_deref(), args.token_file.as_deref(), &token_env)?;

    let (effective_cfg, effective_cfg_path, data_dir, key_path, known_hosts_path, token_file_path, mut actions) =
        if args.standard_paths {
            let svc_name = validated_service_name
                .clone()
                .unwrap_or_else(|| DEFAULT_STANDARD_SERVICE_NAME.to_string());
            let base_dir = standard_paths_base_dir(&svc_name, args.system);
            let layout = prepare_standard_paths_layout(StandardPathsOptions {
                source_config_path: &args.config_path,
                data_dir: &base_dir,
                service_name: &svc_name,
                profile_name: &profile_name,
                key_from: args.key_from.as_deref(),
                token: resolved_token.as_deref(),
                force: args.force,
                system: args.system,
            })?;
            (
                layout.config,
                layout.config_path,
                Some(base_dir),
                Some(layout.key_path),
                Some(layout.known_hosts_path),
                layout.token_file_path,
                layout.actions,
            )
        } else {
            let acts = prepare_setup_files(
                &args.config_path,
                &source_cfg,
                &profile_name,
                args.key_from.as_deref(),
                args.system,
            )?;
            (source_cfg, args.config_path.clone(), None, None, None, None, acts)
        };

    let effective_service_name = validated_service_name.clone().unwrap_or_else(|| {
        if args.standard_paths {
            DEFAULT_STANDARD_SERVICE_NAME.to_string()
        } else {
            match &target {
                PlannedServiceTarget::Agent { .. } => DEFAULT_STANDARD_SERVICE_NAME.to_string(),
                PlannedServiceTarget::Profile(p) => format!("tetherctl-{p}"),
            }
        }
    });

    let env_actions = persist_agent_env_vars(EnvPersistOptions {
        config_path: &effective_cfg_path,
        service_name: &effective_service_name,
        data_dir: data_dir.as_deref(),
        token_file_path: token_file_path.as_deref(),
        token_env: &token_env,
        token: resolved_token.as_deref(),
        system: args.system,
    })?;
    actions.extend(env_actions);

    let doctor_rep = run_doctor(&effective_cfg_path, &effective_cfg, &profile_name, true).await;
    if !doctor_rep.ok {
        if args.json {
            println!("{}", serde_json::to_string_pretty(&doctor_rep)?);
        } else {
            eprintln!("El preflight offline (doctor --skip-network) falló para '{profile_name}':");
            for chk in &doctor_rep.checks {
                eprintln!("  [{:?}] {}: {}", chk.status, chk.name, chk.detail);
            }
        }
        return Ok(ExitCode::FAILURE);
    }
    actions.push(format!("doctor --skip-network OK para '{profile_name}'"));

    let custom_name_opt = if args.standard_paths || validated_service_name.is_some() {
        Some(effective_service_name.as_str())
    } else {
        None
    };

    let mut removed_duplicates = Vec::new();
    let (service_target_label, installed_unit_or_task) = match &target {
        PlannedServiceTarget::Agent { .. } => {
            removed_duplicates =
                cleanup_conflicting_agent_profile_services(&effective_cfg, args.system);
            if !removed_duplicates.is_empty() {
                actions.push(format!(
                    "Servicios duplicados eliminados: {}",
                    removed_duplicates.join(", ")
                ));
            }
            let ag = effective_cfg.require_agent()?;
            if service_exists_with_name("agent", args.system, ServiceKind::Agent, custom_name_opt)
            {
                actions.push("Servicio previo del agente reemplazado idempotente".to_string());
            }
            let spec = ServiceSpec::build(
                "agent",
                &effective_cfg_path,
                args.system,
                ServiceKind::Agent,
                Some((
                    ag.ssh_host.clone(),
                    ag.effective_tunnel_ports(&effective_cfg.profiles),
                )),
            )?
            .with_service_name(custom_name_opt)?;
            install_service_spec(&spec, false)?;
            #[cfg(target_os = "windows")]
            let svc_label = spec.windows_task_name();
            #[cfg(not(target_os = "windows"))]
            let svc_label = spec.systemd_unit_name();
            actions.push(format!("Servicio '{svc_label}' instalado y habilitado"));
            ("agent".to_string(), svc_label)
        }
        PlannedServiceTarget::Profile(p) => {
            let prof = &effective_cfg.profiles[p];
            if service_exists_with_name(p, args.system, ServiceKind::Tunnel, custom_name_opt) {
                actions.push(format!("Servicio previo '{p}' reemplazado idempotente"));
            }
            let spec = ServiceSpec::build(
                p,
                &effective_cfg_path,
                args.system,
                ServiceKind::Tunnel,
                Some((prof.ssh_host.clone(), prof.effective_tunnel_ports())),
            )?
            .with_service_name(custom_name_opt)?;
            install_service_spec(&spec, false)?;
            #[cfg(target_os = "windows")]
            let svc_label = spec.windows_task_name();
            #[cfg(not(target_os = "windows"))]
            let svc_label = spec.systemd_unit_name();
            actions.push(format!(
                "Servicio '{svc_label}' para perfil '{p}' instalado y habilitado"
            ));
            (format!("profile:{p}"), svc_label)
        }
    };

    #[cfg(target_os = "windows")]
    let verify_command = format!("schtasks /query /tn {installed_unit_or_task}");
    #[cfg(not(target_os = "windows"))]
    let verify_command = if args.system {
        format!("systemctl is-active {installed_unit_or_task}")
    } else {
        format!("systemctl --user is-active {installed_unit_or_task}")
    };

    let cfg_display = effective_cfg_path.display().to_string();
    let data_prefix = data_dir
        .as_ref()
        .map(|d| format!("TETHER_DATA_DIR={} ", d.display()))
        .unwrap_or_default();
    let next_commands = vec![
        verify_command.clone(),
        format!("{data_prefix}tetherctl --config {cfg_display} doctor --profile {profile_name} --json"),
        format!("{data_prefix}tetherctl --config {cfg_display} status --json"),
    ];

    let report = SetupReport {
        ok: true,
        config: cfg_display,
        profile: profile_name,
        service_target: service_target_label,
        service_name: installed_unit_or_task,
        data_dir: data_dir.as_ref().map(|d| d.display().to_string()),
        key_path: key_path.as_ref().map(|k| k.display().to_string()),
        known_hosts_path: known_hosts_path.as_ref().map(|k| k.display().to_string()),
        token_file: token_file_path.as_ref().map(|t| t.display().to_string()),
        removed_duplicate_services: removed_duplicates,
        actions,
        doctor_ok: true,
        verify_command,
        next_commands,
    };

    if args.json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        println!(
            "Setup completado para '{}' (servicio: {}):",
            report.profile, report.service_name
        );
        for act in &report.actions {
            println!("  [OK] {act}");
        }
        println!("\nRutas finales:");
        println!("  Config:     {}", report.config);
        if let Some(ref d) = report.data_dir {
            println!("  Data dir:   {d}");
        }
        if let Some(ref k) = report.key_path {
            println!("  SSH key:    {k}");
        }
        if let Some(ref kh) = report.known_hosts_path {
            println!("  KnownHosts: {kh}");
        }
        if let Some(ref tf) = report.token_file {
            println!("  Token file: {tf}");
        }
        println!("\nVerificar servicio:\n  {}", report.verify_command);
        println!("\nSiguientes comandos recomendados:");
        for cmd in &report.next_commands {
            println!("  {cmd}");
        }
    }

    Ok(ExitCode::SUCCESS)
}

/// Render the exact hardened `/root/.ssh/authorized_keys` line to add on the VPS for an
/// external client: web-only guests get only `permitopen="<remote_bind>"`, while admin controllers
/// also get `permitopen="127.0.0.1:<control_port>"`.
pub fn format_vps_authorized_keys_line(
    remote_bind: &str,
    control_port: Option<u16>,
    identity_path: &str,
) -> String {
    let mut opts = format!("restrict,port-forwarding,permitopen=\"{remote_bind}\"");
    if let Some(cp) = control_port {
        opts.push_str(&format!(",permitopen=\"127.0.0.1:{cp}\""));
    }

    let pub_key = expand_tilde(identity_path)
        .ok()
        .map(|p| {
            let s = p.to_string_lossy();
            if s.ends_with(".pub") {
                p
            } else {
                PathBuf::from(format!("{s}.pub"))
            }
        })
        .and_then(|pub_path| fs::read_to_string(pub_path).ok())
        .and_then(|content| {
            content
                .lines()
                .map(str::trim)
                .find(|l| !l.is_empty())
                .map(ToString::to_string)
        })
        .unwrap_or_else(|| "<PEGA_AQUI_TU_LLAVE_PUBLICA_ED25519>".to_string());

    format!("{opts} {pub_key}")
}

/// Write/update `[endpoints.<e>]` and `[profiles.<e>-local]` cleanly without storing any token,
/// or only `[profiles.<e>-local]` when `args.web_only` is true.
pub fn build_controller_config(
    existing: Config,
    args: &SetupControllerArgs,
) -> Result<(Config, String)> {
    let raw_vps = args.vps.trim();
    let (vps_host, vps_port) = if (raw_vps.contains(':') && !raw_vps.starts_with('['))
        || (raw_vps.starts_with('[') && raw_vps.contains("]:"))
    {
        parse_host_port(raw_vps)?
    } else {
        (raw_vps.to_string(), 22)
    };
    if vps_host.is_empty() {
        bail!("--vps no puede estar vacío");
    }

    let endpoint_name = args.endpoint.trim();
    if endpoint_name.is_empty() {
        bail!("--endpoint no puede estar vacío");
    }
    let profile_name = format!("{endpoint_name}-local");
    let (_, local_port) = parse_host_port(&args.local_bind)?;
    let health_url = args
        .health_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .or_else(|| Some(format!("http://127.0.0.1:{local_port}/")));

    let mut cfg = existing;
    let remote_agent = if args.web_only {
        None
    } else {
        cfg.endpoints.insert(
            endpoint_name.to_string(),
            EndpointConfig {
                vps_host: vps_host.clone(),
                vps_port,
                vps_user: args.vps_user.clone(),
                identity_file: Some(args.identity.clone()),
                control_port: args.control_port,
                token_env: "TETHER_AGENT_TOKEN".to_string(),
                known_hosts_file: args.known_hosts.clone(),
            },
        );
        Some(
            args.remote_agent
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(endpoint_name)
                .to_string(),
        )
    };
    cfg.profiles.insert(
        profile_name.clone(),
        ProfileConfig {
            mode: TunnelMode::Local,
            ssh_host: vps_host,
            ssh_port: vps_port,
            tunnel_port: None,
            tunnel_ports: Vec::new(),
            ssh_user: args.vps_user.clone(),
            identity_file: Some(args.identity.clone()),
            local_bind: args.local_bind.clone(),
            remote_bind: args.remote_bind.clone(),
            health_url,
            check_interval_secs: 20,
            max_failures: 3,
            backend: SshBackend::Russh,
            known_hosts_file: args.known_hosts.clone(),
            cloud_ttl_hours: 0,
            auto_destroy_on_stop: false,
            label_prefix: "tether".to_string(),
            cloud_region: None,
            cloud_plan: None,
            cloud_os: None,
            duckdns_domain: None,
            remote_agent,
            max_cost_usd: None,
            keepalive_jitter_secs: 3,
            proxy_command: None,
        },
    );
    cfg.validate()?;
    Ok((cfg, profile_name))
}

/// Configure an external controller host (`[endpoints.<e>]` + `[profiles.<e>-local]`, or solo-web)
/// in one command.
pub async fn run_setup_controller(args: SetupControllerArgs) -> Result<ExitCode> {
    let existing = if args.config_path.exists() {
        Config::load(&args.config_path)?
    } else {
        Config::default()
    };
    let (cfg, profile_name) = build_controller_config(existing, &args)?;
    let expanded_cfg = if args.config_path.to_string_lossy().starts_with('~') {
        expand_tilde(&args.config_path.to_string_lossy())?
    } else {
        args.config_path.clone()
    };
    if expanded_cfg.exists() && !args.yes && std::io::stdin().is_terminal() {
        prompt_confirm(&format!(
            "¿Actualizar configuracion de '{}' / [profiles.{profile_name}] en '{}'?",
            args.endpoint,
            expanded_cfg.display()
        ))?;
    }
    cfg.save(&expanded_cfg)?;

    let mut remote_status: Option<serde_json::Value> = None;
    let mut remote_error: Option<String> = None;
    if !args.web_only {
        let tok = resolve_setup_token(
            args.token.as_deref(),
            args.token_file.as_deref(),
            "TETHER_AGENT_TOKEN",
        )?;
        if let Some(token_val) = tok.as_deref() {
            let target = resolve_remote_target(&cfg, Some(&args.endpoint), Some(&profile_name))?;
            match call_remote_rpc_with_token(&target, "status", serde_json::json!({}), Some(token_val))
                .await
            {
                Ok(val) => remote_status = Some(val),
                Err(e) => remote_error = Some(sanitize_text(&e.to_string())),
            }
        }
    }

    let vps_auth_line = format_vps_authorized_keys_line(
        &args.remote_bind,
        if args.web_only {
            None
        } else {
            Some(args.control_port)
        },
        &args.identity,
    );

    let mut service_installed = false;
    if args.install_service
        && let Some(prof) = cfg.profiles.get(&profile_name)
    {
        let spec = ServiceSpec::build(
            &profile_name,
            &expanded_cfg,
            args.system,
            ServiceKind::Tunnel,
            Some((prof.ssh_host.clone(), prof.effective_tunnel_ports())),
        )?;
        install_service_spec(&spec, false)?;
        service_installed = true;
    }

    let next_cmd = format!(
        "tetherctl --config {} attach --profile {} --wait",
        expanded_cfg.display(),
        profile_name
    );
    let sys_flag = if args.system { " --system" } else { "" };
    let persistent_cmd = format!(
        "tetherctl --config {} install-service --profile {}{}",
        expanded_cfg.display(),
        profile_name,
        sys_flag
    );

    if args.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "ok": remote_error.is_none(),
                "config": expanded_cfg.display().to_string(),
                "endpoint": args.endpoint,
                "profile": profile_name,
                "web_only": args.web_only,
                "service_installed": service_installed,
                "vps_authorized_keys_line": vps_auth_line,
                "remote_status": remote_status,
                "remote_error": remote_error,
                "next_command": next_cmd,
                "persistent_service_command": persistent_cmd,
            }))?
        );
    } else {
        let role_label = if args.web_only {
            "Invitado solo-web (sin acceso de control :9010 ni token)"
        } else {
            "Controlador administrador (web + control remoto :9010)"
        };
        println!("Controlador configurado en: {}", expanded_cfg.display());
        println!("  Rol: {role_label}");
        println!("  Endpoint: {}", args.endpoint);
        println!("  Perfil local (-L): {profile_name} ({} -> {})", args.local_bind, args.remote_bind);
        if service_installed {
            println!("  [OK] Servicio persistente instalado y habilitado para '{profile_name}' (sobrevive a cerrar terminal, suspensión y reinicio).");
        }
        if !args.web_only {
            if let Some(st) = remote_status {
                println!("  [OK] Canal remoto respondió:\n{}", serde_json::to_string_pretty(&st)?);
            } else if let Some(err) = remote_error {
                println!("  [WARN] Canal remoto no respondió aún: {err}");
            } else {
                println!("  [INFO] Exporta TETHER_AGENT_TOKEN (o pasa --token) para probar `remote status`.");
            }
        }
        println!("\nLínea endurecida sugerida para `/root/.ssh/authorized_keys` en el VPS:");
        println!("  {vps_auth_line}");
        if service_installed {
            println!("\nPrueba directa:\n  curl -I {}", args.health_url.as_deref().unwrap_or("http://127.0.0.1:8080/"));
        } else {
            println!("\nUso rápido en primer plano:\n  {next_cmd}");
            println!("\nPara dejarlo persistente (sobrevive a cerrar terminal, suspensión y reinicio, sin tmux):\n  {persistent_cmd}");
        }
    }

    Ok(ExitCode::SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AgentConfig;

    #[test]
    fn setup_is_idempotent_and_picks_agent_when_profile_managed() {
        let tmp = std::env::temp_dir().join(format!("tetherctl-setup-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();

        let src_key = tmp.join("source_id_ed25519");
        fs::write(&src_key, "-----BEGIN OPENSSH PRIVATE KEY-----\ntest\n").unwrap();
        let dest_key = tmp.join("keys").join("id_ed25519");
        let kh_path = tmp.join("known_hosts");
        let cfg_path = tmp.join("tether.toml");

        let mut cfg = Config {
            agent: Some(AgentConfig {
                profiles: vec!["visionweb-rev".to_string()],
                identity_file: Some(dest_key.display().to_string()),
                known_hosts_file: Some(kh_path.display().to_string()),
                ..Default::default()
            }),
            ..Default::default()
        };
        cfg.profiles.insert(
            "visionweb-rev".to_string(),
            ProfileConfig {
                mode: TunnelMode::Reverse,
                ssh_host: "203.0.113.10".to_string(),
                ssh_port: 8080,
                tunnel_port: None,
                tunnel_ports: vec![],
                ssh_user: "root".to_string(),
                identity_file: Some(dest_key.display().to_string()),
                local_bind: "198.51.100.20:80".to_string(),
                remote_bind: "127.0.0.1:9000".to_string(),
                health_url: None,
                check_interval_secs: 20,
                max_failures: 3,
                backend: SshBackend::Russh,
                known_hosts_file: Some(kh_path.display().to_string()),
                cloud_ttl_hours: 0,
                auto_destroy_on_stop: false,
                label_prefix: "tether".to_string(),
                cloud_region: None,
                cloud_plan: None,
                cloud_os: None,
                duckdns_domain: None,
                remote_agent: None,
                max_cost_usd: None,
                keepalive_jitter_secs: 3,
                proxy_command: None,
            },
        );
        cfg.save(&cfg_path).unwrap();

        let (prof_name, plan) = plan_setup_service(&cfg, Some("visionweb-rev")).unwrap();
        assert_eq!(prof_name, "visionweb-rev");
        assert!(matches!(plan, PlannedServiceTarget::Agent { .. }));

        // Calling prepare_setup_files twice must remain idempotent.
        prepare_setup_files(&cfg_path, &cfg, "visionweb-rev", Some(&src_key), false).unwrap();
        prepare_setup_files(&cfg_path, &cfg, "visionweb-rev", Some(&src_key), false).unwrap();
        assert!(dest_key.exists());
        assert!(kh_path.exists());

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&dest_key).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn setup_controller_writes_valid_toml_without_token() {
        let tmp = std::env::temp_dir().join(format!(
            "tetherctl-setup-ctrl-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        let cfg_path = tmp.join("ctrl.toml");

        let args = SetupControllerArgs {
            config_path: cfg_path.clone(),
            endpoint: "sede-a".to_string(),
            vps: "203.0.113.10:8080".to_string(),
            vps_user: "root".to_string(),
            identity: "/tmp/id_ed25519".to_string(),
            known_hosts: Some("/tmp/known_hosts".to_string()),
            control_port: 9010,
            token: Some("super-secret-do-not-write".to_string()),
            token_file: None,
            local_bind: "127.0.0.1:8080".to_string(),
            remote_bind: "127.0.0.1:9000".to_string(),
            health_url: Some("http://127.0.0.1:8080/login.php".to_string()),
            remote_agent: None,
            web_only: false,
            install_service: false,
            system: false,
            yes: true,
            json: false,
        };

        let (cfg, pname) = build_controller_config(Config::default(), &args).unwrap();
        assert_eq!(pname, "sede-a-local");
        cfg.save(&cfg_path).unwrap();

        let saved_raw = fs::read_to_string(&cfg_path).unwrap();
        assert!(!saved_raw.contains("super-secret-do-not-write"));
        let reloaded = Config::load(&cfg_path).unwrap();
        assert_eq!(reloaded.endpoints["sede-a"].vps_port, 8080);
        assert_eq!(
            reloaded.profiles["sede-a-local"].remote_agent.as_deref(),
            Some("sede-a")
        );

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn setup_controller_web_only_isolates_profile_and_renders_permitopen() {
        let tmp = std::env::temp_dir().join(format!(
            "tetherctl-setup-webonly-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        let key_priv = tmp.join("guest_key");
        let key_pub = tmp.join("guest_key.pub");
        fs::write(&key_pub, "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAITestGuest guest@pc\n").unwrap();

        let args = SetupControllerArgs {
            config_path: tmp.join("guest.toml"),
            endpoint: "valledupar".to_string(),
            vps: "203.0.113.10:8080".to_string(),
            vps_user: "root".to_string(),
            identity: key_priv.display().to_string(),
            known_hosts: None,
            control_port: 9010,
            token: None,
            token_file: None,
            local_bind: "127.0.0.1:8080".to_string(),
            remote_bind: "127.0.0.1:9000".to_string(),
            health_url: Some("http://127.0.0.1:8080/visionweb/login.php".to_string()),
            remote_agent: None,
            web_only: true,
            install_service: false,
            system: false,
            yes: true,
            json: false,
        };

        let (cfg, pname) = build_controller_config(Config::default(), &args).unwrap();
        assert_eq!(pname, "valledupar-local");
        assert!(cfg.endpoints.is_empty());
        assert!(cfg.profiles["valledupar-local"].remote_agent.is_none());

        let guest_line =
            format_vps_authorized_keys_line("127.0.0.1:9000", None, &key_priv.display().to_string());
        assert!(guest_line.starts_with("restrict,port-forwarding,permitopen=\"127.0.0.1:9000\" ssh-ed25519"));
        assert!(!guest_line.contains("9010"));

        let admin_line = format_vps_authorized_keys_line(
            "127.0.0.1:9000",
            Some(9010),
            &key_priv.display().to_string(),
        );
        assert!(admin_line.contains("permitopen=\"127.0.0.1:9000\",permitopen=\"127.0.0.1:9010\""));

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn setup_standard_paths_is_idempotent() {
        let tmp = std::env::temp_dir().join(format!(
            "tetherctl-stdpaths-idemp-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();

        let src_cfg = tmp.join("source.toml");
        let src_key = tmp.join("id_src");
        fs::write(&src_key, "-----BEGIN OPENSSH PRIVATE KEY-----\ntest\n").unwrap();
        fs::write(
            tmp.join("id_src.pub"),
            "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAITest test@lab\n",
        )
        .unwrap();
        fs::write(
            &src_cfg,
            r#"
[agent]
listen = "127.0.0.1:9010"
control_port = 9010
ssh_host = "203.0.113.10"
ssh_port = 443
ssh_user = "root"
profiles = ["lab-rev"]

[profiles.lab-rev]
mode = "reverse"
ssh_host = "203.0.113.10"
ssh_port = 443
ssh_user = "root"
local_bind = "198.51.100.20:80"
remote_bind = "127.0.0.1:9000"
"#,
        )
        .unwrap();

        let data_dir = tmp.join("var_lib_svc");
        let secret = "token-idempotente-123";

        let res1 = prepare_standard_paths_layout(StandardPathsOptions {
            source_config_path: &src_cfg,
            data_dir: &data_dir,
            service_name: "tetherctl-lab1",
            profile_name: "lab-rev",
            key_from: Some(&src_key),
            token: Some(secret),
            force: false,
            system: false,
        })
        .unwrap();
        assert!(res1.config_path.exists());
        assert!(res1.key_path.exists());
        assert!(res1.known_hosts_path.exists());
        assert!(res1.token_file_path.as_ref().unwrap().exists());
        assert!(data_dir.join("state").is_dir());
        assert!(data_dir.join("logs").is_dir());

        // Second run without --force must succeed cleanly because .tetherctl-managed exists.
        let res2 = prepare_standard_paths_layout(StandardPathsOptions {
            source_config_path: &src_cfg,
            data_dir: &data_dir,
            service_name: "tetherctl-lab1",
            profile_name: "lab-rev",
            key_from: Some(&src_key),
            token: Some(secret),
            force: false,
            system: false,
        })
        .unwrap();

        let saved_toml = fs::read_to_string(&res2.config_path).unwrap();
        assert!(!saved_toml.contains(secret));
        assert!(res2.config.profiles["lab-rev"].keepalive_jitter_secs == 15);
        assert!(res2.config.profiles["lab-rev"].check_interval_secs == 60);
        assert_eq!(res2.config.profiles["lab-rev"].tunnel_ports, vec![443, 8080, 22]);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(&data_dir).unwrap().permissions().mode() & 0o777, 0o700);
            assert_eq!(fs::metadata(&res2.config_path).unwrap().permissions().mode() & 0o777, 0o600);
            assert_eq!(fs::metadata(&res2.key_path).unwrap().permissions().mode() & 0o777, 0o600);
            assert_eq!(
                fs::metadata(res2.token_file_path.unwrap()).unwrap().permissions().mode() & 0o777,
                0o600
            );
            assert_eq!(
                fs::metadata(&res2.known_hosts_path).unwrap().permissions().mode() & 0o777,
                0o644
            );
        }

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn setup_standard_paths_refuses_existing_config_without_force_and_allows_force() {
        let tmp = std::env::temp_dir().join(format!(
            "tetherctl-stdpaths-force-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();

        let src_cfg = tmp.join("source.toml");
        fs::write(
            &src_cfg,
            r#"
[profiles.lab-rev]
mode = "reverse"
ssh_host = "203.0.113.10"
ssh_port = 443
ssh_user = "root"
local_bind = "198.51.100.20:80"
remote_bind = "127.0.0.1:9000"
"#,
        )
        .unwrap();

        let data_dir = tmp.join("existing_foreign");
        fs::create_dir_all(&data_dir).unwrap();
        fs::write(data_dir.join("tether.toml"), "# foreign file").unwrap();

        let err = prepare_standard_paths_layout(StandardPathsOptions {
            source_config_path: &src_cfg,
            data_dir: &data_dir,
            service_name: "tetherctl-agent",
            profile_name: "lab-rev",
            key_from: None,
            token: Some("tok"),
            force: false,
            system: false,
        })
        .unwrap_err()
        .to_string();
        assert!(err.contains("--force"));

        // With --force it proceeds cleanly.
        let ok = prepare_standard_paths_layout(StandardPathsOptions {
            source_config_path: &src_cfg,
            data_dir: &data_dir,
            service_name: "tetherctl-agent",
            profile_name: "lab-rev",
            key_from: None,
            token: Some("tok"),
            force: true,
            system: false,
        })
        .unwrap();
        assert!(ok.config_path.exists());

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn standard_paths_applies_operational_defaults_only_when_not_overridden() {
        let raw = r#"
[profiles.defaults-prof]
mode = "reverse"
ssh_host = "203.0.113.10"
ssh_user = "root"
local_bind = "198.51.100.20:80"
remote_bind = "127.0.0.1:9000"

[profiles.custom-prof]
mode = "reverse"
ssh_host = "203.0.113.10"
ssh_port = 8080
tunnel_port = 8080
ssh_user = "root"
local_bind = "198.51.100.20:80"
remote_bind = "127.0.0.1:9000"
check_interval_secs = 30
keepalive_jitter_secs = 5
"#;
        let mut cfg: Config = toml::from_str(raw).unwrap();
        let data_dir = Path::new("/var/lib/tetherctl-lab2");
        apply_standard_paths_defaults(&mut cfg, raw, data_dir, true).unwrap();

        let p_def = &cfg.profiles["defaults-prof"];
        assert_eq!(p_def.keepalive_jitter_secs, 15);
        assert_eq!(p_def.check_interval_secs, 60);
        assert_eq!(p_def.tunnel_ports, vec![443, 8080, 22]);

        let p_cust = &cfg.profiles["custom-prof"];
        assert_eq!(p_cust.keepalive_jitter_secs, 5);
        assert_eq!(p_cust.check_interval_secs, 30);
        assert!(p_cust.tunnel_ports.is_empty());
        assert_eq!(p_cust.tunnel_port, Some(8080));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn validate_deployment_script_passes_and_fails_with_expected_exit_codes() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = std::env::temp_dir().join(format!(
            "tetherctl-validate-script-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&tmp);
        let bin_dir = tmp.join("bin");
        let systemd_dir = tmp.join("systemd");
        let home_dir = tmp.join("home");
        let data_dir = tmp.join("var_lib_svc");
        let legacy_etc = tmp.join("etc_tetherctl_absent");

        fs::create_dir_all(&bin_dir).unwrap();
        fs::create_dir_all(&systemd_dir).unwrap();
        fs::create_dir_all(&home_dir).unwrap();
        fs::create_dir_all(data_dir.join("keys")).unwrap();
        fs::create_dir_all(data_dir.join("state/diag")).unwrap();

        fs::write(systemd_dir.join("tetherctl-lab1.service"), "[Unit]\n").unwrap();
        let cfg_path = data_dir.join("tether.toml");
        fs::write(
            &cfg_path,
            r#"
[profiles.lab-rev]
mode = "reverse"
ssh_host = "203.0.113.10"
ssh_port = 443
tunnel_ports = [443, 8080, 22]
ssh_user = "root"
identity_file = "/tmp/k"
local_bind = "198.51.100.20:80"
remote_bind = "127.0.0.1:9000"
check_interval_secs = 60
keepalive_jitter_secs = 15
"#,
        )
        .unwrap();
        fs::set_permissions(&cfg_path, fs::Permissions::from_mode(0o600)).unwrap();

        let key_path = data_dir.join("keys/id_ed25519");
        fs::write(&key_path, "KEY\n").unwrap();
        fs::set_permissions(&key_path, fs::Permissions::from_mode(0o600)).unwrap();

        let tok_path = data_dir.join("agent.token");
        fs::write(&tok_path, "secret-token\n").unwrap();
        fs::set_permissions(&tok_path, fs::Permissions::from_mode(0o600)).unwrap();

        let kh_path = data_dir.join("known_hosts");
        fs::write(&kh_path, "203.0.113.10 ssh-ed25519 AAAA\n").unwrap();
        fs::set_permissions(&kh_path, fs::Permissions::from_mode(0o644)).unwrap();

        let sysctl_stub = bin_dir.join("systemctl");
        fs::write(
            &sysctl_stub,
            r#"#!/usr/bin/env bash
case "$1" in
  is-enabled)
    case "$2" in
      sleep.target|suspend.target|hibernate.target|hybrid-sleep.target) echo "masked"; exit 0 ;;
      tetherctl-lab1.service) echo "enabled"; exit 0 ;;
    esac
    ;;
  is-active)
    echo "inactive"; exit 3 ;;
esac
exit 1
"#,
        )
        .unwrap();
        fs::set_permissions(&sysctl_stub, fs::Permissions::from_mode(0o755)).unwrap();

        let tether_stub = bin_dir.join("tetherctl");
        fs::write(
            &tether_stub,
            r#"#!/usr/bin/env bash
for arg in "$@"; do
  if [ "$arg" = "doctor" ]; then
    echo '{"profile":"lab-rev","ok":true,"checks":[{"name":"config","status":"pass","detail":"ok"},{"name":"identity_file","status":"pass","detail":"ok"},{"name":"known_hosts","status":"pass","detail":"ok"}]}'
    exit 0
  fi
  if [ "$arg" = "diag" ]; then
    mkdir -p "${TETHER_DATA_DIR}/state/diag"
    echo '{"snapshot":"ok"}' > "${TETHER_DATA_DIR}/state/diag/lab-rev-latest.json"
    echo '{"ok":true}'
    exit 0
  fi
done
exit 0
"#,
        )
        .unwrap();
        fs::set_permissions(&tether_stub, fs::Permissions::from_mode(0o755)).unwrap();

        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/validate_deployment.sh");
        let orig_path = std::env::var("PATH").unwrap_or_default();
        let test_path = format!("{}:{orig_path}", bin_dir.display());

        let out_pass = std::process::Command::new("bash")
            .arg(&script)
            .args([
                "--service-name",
                "tetherctl-lab1",
                "--data-dir",
                &data_dir.to_string_lossy(),
                "--json",
            ])
            .env("PATH", &test_path)
            .env("TETHER_VALIDATE_SYSTEMD_DIR", &systemd_dir)
            .env("TETHER_VALIDATE_LEGACY_ETC", &legacy_etc)
            .env("TETHER_VALIDATE_HOME", &home_dir)
            .env("TETHER_VALIDATE_BIN", &tether_stub)
            .output()
            .unwrap();
        let stdout_pass = String::from_utf8_lossy(&out_pass.stdout);
        assert!(
            out_pass.status.success(),
            "Se esperaba PASS (0), salida: {stdout_pass} stderr: {}",
            String::from_utf8_lossy(&out_pass.stderr)
        );
        let parsed_pass: serde_json::Value = serde_json::from_str(&stdout_pass).unwrap();
        assert_eq!(parsed_pass["overall"], "PASS");
        assert_eq!(parsed_pass["checks"].as_array().unwrap().len(), 12);

        // Break agent.token permissions and ensure exit code 1 + overall FAIL.
        fs::set_permissions(&tok_path, fs::Permissions::from_mode(0o644)).unwrap();
        let out_fail = std::process::Command::new("bash")
            .arg(&script)
            .args([
                "--service-name",
                "tetherctl-lab1",
                "--data-dir",
                &data_dir.to_string_lossy(),
                "--json",
            ])
            .env("PATH", &test_path)
            .env("TETHER_VALIDATE_SYSTEMD_DIR", &systemd_dir)
            .env("TETHER_VALIDATE_LEGACY_ETC", &legacy_etc)
            .env("TETHER_VALIDATE_HOME", &home_dir)
            .env("TETHER_VALIDATE_BIN", &tether_stub)
            .output()
            .unwrap();
        assert!(!out_fail.status.success());
        let parsed_fail: serde_json::Value =
            serde_json::from_str(&String::from_utf8_lossy(&out_fail.stdout)).unwrap();
        assert_eq!(parsed_fail["overall"], "FAIL");

        let _ = fs::remove_dir_all(&tmp);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn setup_maint_ssh_and_edit_config_enforce_least_privilege() {
        use std::os::unix::fs::{PermissionsExt, symlink};

        let tmp = std::env::temp_dir().join(format!(
            "tetherctl-maint-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&tmp);
        let root_dir = tmp.join("root");
        let bin_dir = tmp.join("bin");
        let data_dir = root_dir.join("var/lib/tetherctl-lab1");
        let sys_dir = root_dir.join("etc/systemd/system/tetherctl-lab1.service.d");
        fs::create_dir_all(&root_dir).unwrap();
        fs::create_dir_all(&bin_dir).unwrap();
        fs::create_dir_all(&data_dir).unwrap();
        fs::create_dir_all(&sys_dir).unwrap();

        let tether_stub = bin_dir.join("tetherctl");
        fs::write(
            &tether_stub,
            r#"#!/usr/bin/env bash
cfg=""
while [ "$#" -gt 0 ]; do
  if [ "$1" = "--config" ]; then cfg="$2"; shift 2; continue; fi
  if [ "$1" = "doctor" ]; then
    if grep -q "INVALID_TOML_SENTINEL" "$cfg" 2>/dev/null; then
      echo '{"ok":false}'
      exit 2
    fi
    echo '{"ok":true}'
    exit 0
  fi
  shift
done
exit 0
"#,
        )
        .unwrap();
        fs::set_permissions(&tether_stub, fs::Permissions::from_mode(0o755)).unwrap();

        let setup_script =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/setup_maint_ssh.sh");
        let run_setup_maint = |extra_args: &[&str]| {
            let mut cmd = std::process::Command::new("bash");
            cmd.arg(&setup_script).args([
                "--service-name",
                "tetherctl-lab1",
                "--tether-bin",
                &tether_stub.to_string_lossy(),
                "--root-dir",
                &root_dir.to_string_lossy(),
            ]);
            cmd.args(extra_args);
            cmd.output().unwrap()
        };

        // First + second invocation: verify idempotency.
        let out1 = run_setup_maint(&[]);
        assert!(
            out1.status.success(),
            "setup_maint_ssh 1 failed: {}",
            String::from_utf8_lossy(&out1.stderr)
        );
        let out2 = run_setup_maint(&[]);
        assert!(
            out2.status.success(),
            "setup_maint_ssh 2 failed: {}",
            String::from_utf8_lossy(&out2.stderr)
        );

        let sudoers_file = root_dir.join("etc/sudoers.d/tether-maint");
        let helper_file = root_dir.join("usr/local/bin/tetherctl-edit-config");
        let conf_file = root_dir.join("etc/tetherctl-maint.conf");
        let sshd_file = root_dir.join("etc/ssh/sshd_config.d/98-tether-maint.conf");
        assert!(sudoers_file.exists());
        assert!(helper_file.exists());
        assert!(conf_file.exists());
        assert!(sshd_file.exists());

        // Validate sudoers syntax using visudo if installed.
        if let Ok(vout) = std::process::Command::new("visudo")
            .args(["-c", "-f"])
            .arg(&sudoers_file)
            .output()
        {
            assert!(
                vout.status.success(),
                "visudo failed: {}",
                String::from_utf8_lossy(&vout.stderr)
            );
        }

        // Positive & negative checks on active rules of tether-maint.
        let raw_sudoers = fs::read_to_string(&sudoers_file).unwrap();
        let active_rules: String = raw_sudoers
            .lines()
            .filter(|l| !l.trim_start().starts_with('#') && !l.trim().is_empty())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(active_rules.contains("/usr/bin/ls -la /run/tetherctl/"));
        assert!(active_rules.contains("/usr/bin/rm -f /var/lib/tetherctl-lab1/known_hosts.bak"));
        assert!(active_rules.contains(
            "/usr/bin/mv /var/lib/tetherctl-lab1/known_hosts /var/lib/tetherctl-lab1/known_hosts.bak"
        ));
        assert!(!active_rules.contains('*'), "sudoers no debe usar wildcards para compatibilidad con sudo-rs");
        assert!(!active_rules.contains("requiretty"), "sudoers no debe emitir requiretty (incompatible con sudo-rs)");
        assert!(
            active_rules.contains(
                "/usr/local/bin/tetherctl-edit-config /var/lib/tetherctl-lab1/tether.toml"
            )
        );
        assert!(active_rules.contains("repair --yes"));
        assert!(active_rules.contains("rotate-log"));
        assert!(active_rules.contains("update --check --json"));
        assert!(active_rules.contains("update --yes"));
        for forbidden in [
            "rm -rf",
            "/home/",
            "nano",
            "vim",
            "visudo",
            "apt",
            "dnf",
            "bash",
            "su ",
            "cat ",
            "grep ",
            "systemctl edit",
            "daemon-reload",
        ] {
            assert!(
                !active_rules.contains(forbidden),
                "Regla prohibida encontrada en sudoers: '{forbidden}'"
            );
        }

        // Configure sandbox conf for tetherctl-edit-config tests.
        let toml_path = data_dir.join("tether.toml");
        fs::write(&toml_path, "initial = true\n").unwrap();
        let sandbox_conf = tmp.join("maint-sandbox.conf");
        fs::write(
            &sandbox_conf,
            format!(
                "SERVICE_NAME=\"tetherctl-lab1\"\nDATA_DIR=\"{}\"\nSYSTEMD_DIR=\"{}\"\nMAINT_USER=\"maint\"\nTETHER_BIN=\"{}\"\n",
                data_dir.display(),
                root_dir.join("etc/systemd/system").display(),
                tether_stub.display()
            ),
        )
        .unwrap();

        // Negative 1: /etc/passwd rejected with code 2.
        let reject_passwd = std::process::Command::new("bash")
            .arg(&helper_file)
            .arg("/etc/passwd")
            .env("TETHER_MAINT_CONF", &sandbox_conf)
            .env("TETHER_EDIT_CMD", "true")
            .output()
            .unwrap();
        assert_eq!(reject_passwd.status.code(), Some(2));

        // Negative 2: symlink target rejected.
        let outside_target = tmp.join("outside.txt");
        fs::write(&outside_target, "secret").unwrap();
        let sym_path = data_dir.join("symlink.toml");
        symlink(&outside_target, &sym_path).unwrap();
        let reject_sym = std::process::Command::new("bash")
            .arg(&helper_file)
            .arg(&sym_path)
            .env("TETHER_MAINT_CONF", &sandbox_conf)
            .env("TETHER_EDIT_CMD", "true")
            .output()
            .unwrap();
        assert_eq!(reject_sym.status.code(), Some(2));

        // Negative 3: failed doctor --skip-network triggers rollback (original untouched).
        let fail_edit = std::process::Command::new("bash")
            .arg(&helper_file)
            .arg(&toml_path)
            .env("TETHER_MAINT_CONF", &sandbox_conf)
            .env("TETHER_EDIT_CMD", "echo INVALID_TOML_SENTINEL > \"$1\"")
            .output()
            .unwrap();
        assert!(!fail_edit.status.success());
        assert_eq!(fs::read_to_string(&toml_path).unwrap(), "initial = true\n");

        // Positive: valid edit updates atomically with 0600 and preserves .bak.
        let ok_edit = std::process::Command::new("bash")
            .arg(&helper_file)
            .arg(&toml_path)
            .env("TETHER_MAINT_CONF", &sandbox_conf)
            .env("TETHER_EDIT_CMD", "echo valid_updated = true > \"$1\"")
            .output()
            .unwrap();
        assert!(
            ok_edit.status.success(),
            "valid edit failed: {}",
            String::from_utf8_lossy(&ok_edit.stderr)
        );
        assert_eq!(
            fs::read_to_string(&toml_path).unwrap(),
            "valid_updated = true\n"
        );
        assert_eq!(
            fs::read_to_string(data_dir.join("tether.toml.bak")).unwrap(),
            "initial = true\n"
        );
        let toml_mode = fs::metadata(&toml_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(toml_mode, 0o600);

        // Uninstall removes all installed maintenance files cleanly.
        let uninst = run_setup_maint(&["--uninstall"]);
        assert!(uninst.status.success());
        assert!(!sudoers_file.exists());
        assert!(!helper_file.exists());
        assert!(!conf_file.exists());
        assert!(!sshd_file.exists());

        let _ = fs::remove_dir_all(&tmp);
    }
}
