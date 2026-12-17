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
use crate::service::{
    ServiceKind, cleanup_conflicting_agent_profile_services, install_service, service_exists,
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
    removed_duplicate_services: Vec<String>,
    actions: Vec<String>,
    doctor_ok: bool,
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

/// Persist `TETHER_CONFIG` and optionally `TETHER_AGENT_TOKEN` into OS service configuration
/// without printing secret values or embedding them in `tether.toml`.
pub fn persist_agent_env_vars(
    config_path: &Path,
    token_env: &str,
    token: Option<&str>,
    system: bool,
) -> Result<Vec<String>> {
    let mut actions = Vec::new();
    let abs_cfg = fs::canonicalize(config_path).unwrap_or_else(|_| config_path.to_path_buf());

    #[cfg(target_os = "linux")]
    {
        let dropin_dir = if system {
            PathBuf::from("/etc/systemd/system/tetherctl-agent.service.d")
        } else {
            dirs::config_dir()
                .unwrap_or_else(|| PathBuf::from(".config"))
                .join("systemd/user/tetherctl-agent.service.d")
        };
        if fs::create_dir_all(&dropin_dir).is_ok() {
            let override_path = dropin_dir.join("override.conf");
            let mut body = format!("[Service]\nEnvironment=\"TETHER_CONFIG={}\"\n", abs_cfg.display());
            if let Some(tok) = token {
                body.push_str(&format!("Environment=\"{token_env}={tok}\"\n"));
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
        let scope = if system { "Machine" } else { "User" };
        let cfg_str = abs_cfg.to_string_lossy().to_string();
        let mut cmd = std::process::Command::new("powershell.exe");
        cmd.args([
            "-NoProfile",
            "-Command",
            "[Environment]::SetEnvironmentVariable('TETHER_CONFIG', $env:__TETHER_SETUP_CFG, $env:__TETHER_SETUP_SCOPE); if ($env:__TETHER_SETUP_TOK) { [Environment]::SetEnvironmentVariable($env:__TETHER_SETUP_TOK_ENV, $env:__TETHER_SETUP_TOK, $env:__TETHER_SETUP_SCOPE) }",
        ]);
        cmd.env("__TETHER_SETUP_CFG", &cfg_str);
        cmd.env("__TETHER_SETUP_SCOPE", scope);
        cmd.env("__TETHER_SETUP_TOK_ENV", token_env);
        if let Some(tok) = token {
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
        if token.is_some() {
            actions.push(format!("{token_env} persistido en ámbito {scope}"));
        }

        if system && let Some(dir) = abs_cfg.parent() {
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
        let _ = (abs_cfg, token_env, token, system);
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

    let cfg = Config::load(&args.config_path)?;
    let (profile_name, target) = plan_setup_service(&cfg, args.profile.as_deref())?;
    if args.system && !args.yes && std::io::stdin().is_terminal() {
        prompt_confirm(&format!(
            "¿Aplicar setup del sistema para '{profile_name}' (llaves, variables y servicio OS)?"
        ))?;
    }
    let token_env = cfg
        .agent
        .as_ref()
        .map(|a| a.token_env.clone())
        .unwrap_or_else(|| "TETHER_AGENT_TOKEN".to_string());
    let resolved_token =
        resolve_setup_token(args.token.as_deref(), args.token_file.as_deref(), &token_env)?;

    let mut actions = prepare_setup_files(
        &args.config_path,
        &cfg,
        &profile_name,
        args.key_from.as_deref(),
        args.system,
    )?;

    let env_actions = persist_agent_env_vars(
        &args.config_path,
        &token_env,
        resolved_token.as_deref(),
        args.system,
    )?;
    actions.extend(env_actions);

    let doctor_rep = run_doctor(&args.config_path, &cfg, &profile_name, true).await;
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

    let mut removed_duplicates = Vec::new();
    let service_target_label = match &target {
        PlannedServiceTarget::Agent { .. } => {
            removed_duplicates = cleanup_conflicting_agent_profile_services(&cfg, args.system);
            if !removed_duplicates.is_empty() {
                actions.push(format!(
                    "Servicios duplicados eliminados: {}",
                    removed_duplicates.join(", ")
                ));
            }
            let ag = cfg.require_agent()?;
            if service_exists("agent", args.system, ServiceKind::Agent) {
                actions.push("Servicio previo del agente reemplazado idempotente".to_string());
            }
            install_service(
                "agent",
                &args.config_path,
                args.system,
                ServiceKind::Agent,
                Some((
                    ag.ssh_host.clone(),
                    ag.effective_tunnel_ports(&cfg.profiles),
                )),
                false,
            )?;
            actions.push("Servicio TetherCtl agent instalado y habilitado".to_string());
            "agent".to_string()
        }
        PlannedServiceTarget::Profile(p) => {
            let prof = &cfg.profiles[p];
            if service_exists(p, args.system, ServiceKind::Tunnel) {
                actions.push(format!("Servicio previo '{p}' reemplazado idempotente"));
            }
            install_service(
                p,
                &args.config_path,
                args.system,
                ServiceKind::Tunnel,
                Some((prof.ssh_host.clone(), prof.effective_tunnel_ports())),
                false,
            )?;
            actions.push(format!("Servicio para perfil '{p}' instalado y habilitado"));
            format!("profile:{p}")
        }
    };

    let cfg_display = args.config_path.display().to_string();
    let next_commands = vec![
        format!("tetherctl --config {cfg_display} doctor --profile {profile_name} --json"),
        format!("tetherctl --config {cfg_display} status --json"),
    ];

    let report = SetupReport {
        ok: true,
        config: cfg_display,
        profile: profile_name,
        service_target: service_target_label,
        removed_duplicate_services: removed_duplicates,
        actions,
        doctor_ok: true,
        next_commands,
    };

    if args.json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        println!("Setup completado para '{}':", report.profile);
        for act in &report.actions {
            println!("  [OK] {act}");
        }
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

    let next_cmd = format!(
        "tetherctl --config {} attach --profile {} --wait",
        expanded_cfg.display(),
        profile_name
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
                "vps_authorized_keys_line": vps_auth_line,
                "remote_status": remote_status,
                "remote_error": remote_error,
                "next_command": next_cmd,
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
        println!("\nSiguiente comando:\n  {next_cmd}");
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
}
