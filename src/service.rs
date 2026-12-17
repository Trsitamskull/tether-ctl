use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::Serialize;

use crate::config::Config;
use crate::rpc::ERR_FORBIDDEN;

/// Default service/data directory name used when `--standard-paths` is active without `--service-name`.
pub const DEFAULT_STANDARD_SERVICE_NAME: &str = "tetherctl-agent";

/// Type of OS service to install (`Tunnel`, `Watchdog`, or `Agent` control daemon).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceKind {
    Tunnel,
    Watchdog,
    Agent,
}

/// Parameters used to render a systemd unit or Windows Scheduled Task XML.
#[derive(Debug, Clone)]
pub struct ServiceSpec {
    pub profile: String,
    pub service_id: String,
    pub custom_service_name: Option<String>,
    pub kind: ServiceKind,
    pub exe_path: PathBuf,
    pub config_path: PathBuf,
    pub system_scope: bool,
    pub working_dir: PathBuf,
    pub ssh_host: Option<String>,
    pub ssh_ports: Vec<u16>,
}

/// Validate that `--service-name` complies with systemd unit naming rules (`[a-zA-Z0-9:_.-]+`,
/// no spaces, no path separators, no `..`, not starting with `.` or `-`).
pub fn validate_service_name(raw: &str) -> std::result::Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("El nombre de servicio (--service-name) no puede estar vacío".to_string());
    }
    if trimmed.len() > 128 {
        return Err("El nombre de servicio (--service-name) excede 128 caracteres".to_string());
    }
    if trimmed.starts_with('.') || trimmed.starts_with('-') || trimmed.contains("..") {
        return Err(format!(
            "Nombre de servicio inválido '{trimmed}': no puede comenzar con '.'/'-' ni contener '..'"
        ));
    }
    if !trimmed
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, ':' | '_' | '.' | '-'))
    {
        return Err(format!(
            "Nombre de servicio inválido '{trimmed}': solo se permiten [a-zA-Z0-9:_.-], sin espacios ni '/'"
        ));
    }
    Ok(trimmed.to_string())
}

impl ServiceSpec {
    pub fn build(
        profile: &str,
        config_path: &Path,
        system_scope: bool,
        kind: ServiceKind,
        target_probe: Option<(String, Vec<u16>)>,
    ) -> Result<Self> {
        let service_id = if kind == ServiceKind::Agent {
            "agent".to_string()
        } else {
            sanitize_service_id(profile)?
        };
        let exe_path = std::env::current_exe()
            .context("No se pudo resolver la ruta del binario tetherctl")?;
        let abs_config = if config_path.is_absolute() {
            config_path.to_path_buf()
        } else {
            std::env::current_dir()
                .context("No se pudo obtener el directorio actual")?
                .join(config_path)
        };
        let working_dir = abs_config
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));

        let (ssh_host, ssh_ports) = match target_probe {
            Some((h, ports)) => {
                let mut dedup = Vec::new();
                for p in ports {
                    if p > 0 && !dedup.contains(&p) {
                        dedup.push(p);
                    }
                }
                (Some(h), dedup)
            }
            None => (None, Vec::new()),
        };

        Ok(Self {
            profile: profile.to_string(),
            service_id,
            custom_service_name: None,
            kind,
            exe_path,
            config_path: abs_config,
            system_scope,
            working_dir,
            ssh_host,
            ssh_ports,
        })
    }

    pub fn with_service_name(mut self, service_name: Option<&str>) -> Result<Self> {
        if let Some(raw) = service_name {
            let valid = validate_service_name(raw).map_err(|e| anyhow::anyhow!(e))?;
            self.custom_service_name = Some(valid);
        }
        Ok(self)
    }

    #[cfg_attr(target_os = "windows", allow(dead_code))]
    pub fn systemd_unit_name(&self) -> String {
        if let Some(custom) = &self.custom_service_name {
            if custom.ends_with(".service") {
                return custom.clone();
            }
            return format!("{custom}.service");
        }
        match self.kind {
            ServiceKind::Tunnel => format!("tetherctl-{}.service", self.service_id),
            ServiceKind::Watchdog => format!("tetherctl-watchdog-{}.service", self.service_id),
            ServiceKind::Agent => "tetherctl-agent.service".to_string(),
        }
    }

    #[allow(dead_code)]
    pub fn windows_task_name(&self) -> String {
        if let Some(custom) = &self.custom_service_name {
            return custom
                .strip_suffix(".service")
                .unwrap_or(custom)
                .to_string();
        }
        match self.kind {
            ServiceKind::Tunnel => format!("TetherCtl-{}", self.service_id),
            ServiceKind::Watchdog => format!("TetherCtl-Watchdog-{}", self.service_id),
            ServiceKind::Agent => "TetherCtl-Agent".to_string(),
        }
    }

    #[allow(dead_code)]
    fn subcommand_args_plain(&self) -> String {
        match self.kind {
            ServiceKind::Tunnel => format!("up --profile {}", self.profile),
            ServiceKind::Watchdog => format!("cloud watchdog --profile {}", self.profile),
            ServiceKind::Agent => "agent".to_string(),
        }
    }
}

/// Validate and normalize a profile name into a safe OS service identifier.
pub fn sanitize_service_id(profile: &str) -> Result<String> {
    let trimmed = profile.trim();
    if trimmed.is_empty() {
        bail!("El nombre de perfil no puede estar vacío");
    }
    let cleaned: String = trimmed
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    if cleaned.trim_matches('-').is_empty() {
        bail!("El nombre de perfil '{profile}' no produce un identificador de servicio válido");
    }
    Ok(cleaned)
}

/// Render a systemd service unit file (`After=network-online.target`, `Restart=always`, `RestartSec=5`).
#[cfg_attr(target_os = "windows", allow(dead_code))]
pub fn render_systemd_unit(spec: &ServiceSpec) -> String {
    let wanted_by = if spec.system_scope {
        "multi-user.target"
    } else {
        "default.target"
    };
    let exe = quote_systemd_arg(&spec.exe_path.to_string_lossy());
    let cfg = quote_systemd_arg(&spec.config_path.to_string_lossy());
    let profile = quote_systemd_arg(&spec.profile);
    let workdir = spec.working_dir.to_string_lossy();
    let role_desc = match spec.kind {
        ServiceKind::Tunnel => format!("SSH tunnel supervisor ({})", spec.profile),
        ServiceKind::Watchdog => format!("cloud TTL watchdog ({})", spec.profile),
        ServiceKind::Agent => "endpoint control agent".to_string(),
    };
    let exec_cmd = match spec.kind {
        ServiceKind::Tunnel => format!("{exe} --config {cfg} up --profile {profile}"),
        ServiceKind::Watchdog => {
            format!("{exe} --config {cfg} cloud watchdog --profile {profile}")
        }
        ServiceKind::Agent => format!("{exe} --config {cfg} agent"),
    };

    let mut unit = String::new();
    let _ = writeln!(unit, "[Unit]");
    let _ = writeln!(unit, "Description=tetherctl {role_desc}");
    let _ = writeln!(unit, "After=network-online.target");
    let _ = writeln!(unit, "Wants=network-online.target");
    let _ = writeln!(unit);
    let _ = writeln!(unit, "[Service]");
    let _ = writeln!(unit, "Type=simple");
    let _ = writeln!(unit, "WorkingDirectory={workdir}");
    let _ = writeln!(unit, "Environment=TETHER_LOG=info");
    if spec.kind != ServiceKind::Watchdog
        && let Some(host) = spec.ssh_host.as_deref()
        && is_safe_probe_host(host)
        && !host.eq_ignore_ascii_case("auto")
        && !spec.ssh_ports.is_empty()
    {
        let ports_str = spec
            .ssh_ports
            .iter()
            .map(u16::to_string)
            .collect::<Vec<_>>()
            .join(" ");
        let _ = writeln!(
            unit,
            "ExecStartPre=-/bin/sh -c 'command -v nc >/dev/null 2>&1 || exit 0; for i in $(seq 1 15); do for p in {ports_str}; do nc -z -w 2 {host} \"$p\" && exit 0; done; sleep 2; done; exit 0'"
        );
    }
    let _ = writeln!(unit, "ExecStart={exec_cmd}");
    let _ = writeln!(unit, "Restart=always");
    let _ = writeln!(unit, "RestartSec=5");
    let _ = writeln!(unit, "KillMode=control-group");
    let _ = writeln!(unit);
    let _ = writeln!(unit, "[Install]");
    let _ = writeln!(unit, "WantedBy={wanted_by}");
    unit
}

#[cfg_attr(target_os = "windows", allow(dead_code))]
fn is_safe_probe_host(host: &str) -> bool {
    !host.is_empty()
        && host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ':'))
}

#[cfg_attr(target_os = "windows", allow(dead_code))]
fn quote_systemd_arg(arg: &str) -> String {
    if arg.contains([' ', '\t', '"', '\\']) {
        let escaped = arg.replace('\\', "\\\\").replace('"', "\\\"");
        format!("\"{escaped}\"")
    } else {
        arg.to_string()
    }
}

/// Render a Windows Task Scheduler XML definition so the tunnel/watchdog/agent survives reboots,
/// network changes, and closing Git Bash / terminal windows without requiring an interactive session.
#[allow(dead_code)]
pub fn render_windows_task_xml(spec: &ServiceSpec) -> String {
    let exe = xml_escape(&spec.exe_path.to_string_lossy());
    let workdir = xml_escape(&spec.working_dir.to_string_lossy());
    let args = xml_escape(&format!(
        "--config \"{}\" {}",
        spec.config_path.to_string_lossy(),
        spec.subcommand_args_plain()
    ));
    let role_desc = match spec.kind {
        ServiceKind::Tunnel => format!("SSH tunnel supervisor for profile {}", spec.profile),
        ServiceKind::Watchdog => format!("cloud TTL watchdog for profile {}", spec.profile),
        ServiceKind::Agent => "endpoint control agent".to_string(),
    };
    let desc = xml_escape(&format!("tetherctl {role_desc}"));
    let trigger = if spec.system_scope {
        "    <BootTrigger>\n      <Enabled>true</Enabled>\n    </BootTrigger>"
    } else {
        "    <LogonTrigger>\n      <Enabled>true</Enabled>\n    </LogonTrigger>"
    };
    let logon_type = if spec.system_scope {
        "S4U"
    } else {
        "InteractiveToken"
    };
    let run_level = if spec.system_scope {
        "HighestAvailable"
    } else {
        "LeastPrivilege"
    };

    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.3" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>
    <Description>{desc}</Description>
  </RegistrationInfo>
  <Triggers>
{trigger}
  </Triggers>
  <Principals>
    <Principal id="Author">
      <LogonType>{logon_type}</LogonType>
      <RunLevel>{run_level}</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <AllowHardTerminate>true</AllowHardTerminate>
    <StartWhenAvailable>true</StartWhenAvailable>
    <RunOnlyIfNetworkAvailable>false</RunOnlyIfNetworkAvailable>
    <IdleSettings>
      <StopOnIdleEnd>false</StopOnIdleEnd>
      <RestartOnIdle>false</RestartOnIdle>
    </IdleSettings>
    <AllowStartOnDemand>true</AllowStartOnDemand>
    <Enabled>true</Enabled>
    <Hidden>true</Hidden>
    <RunOnlyIfIdle>false</RunOnlyIfIdle>
    <DisallowStartOnRemoteAppSession>false</DisallowStartOnRemoteAppSession>
    <UseUnifiedSchedulingEngine>true</UseUnifiedSchedulingEngine>
    <WakeToRun>false</WakeToRun>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>7</Priority>
    <RestartOnFailure>
      <Interval>PT1M</Interval>
      <Count>999</Count>
    </RestartOnFailure>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>{exe}</Command>
      <Arguments>{args}</Arguments>
      <WorkingDirectory>{workdir}</WorkingDirectory>
    </Exec>
  </Actions>
</Task>
"#
    )
}

#[allow(dead_code)]
fn xml_escape(input: &str) -> String {
    input
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

/// Render the platform-appropriate service definition (`systemd` unit on Unix, Task Scheduler XML on Windows).
pub fn render_service_definition(spec: &ServiceSpec) -> String {
    #[cfg(target_os = "windows")]
    {
        render_windows_task_xml(spec)
    }
    #[cfg(not(target_os = "windows"))]
    {
        render_systemd_unit(spec)
    }
}

/// Concise human-readable summary of a service definition (shown by default on `--dry-run`).
pub fn render_service_summary(spec: &ServiceSpec) -> String {
    let exe = spec.exe_path.display();
    let cfg = spec.config_path.display();
    let sub = spec.subcommand_args_plain();
    #[cfg(target_os = "windows")]
    {
        let task_name = spec.windows_task_name();
        let trigger = if spec.system_scope {
            "S4U, BootTrigger"
        } else {
            "InteractiveToken, LogonTrigger"
        };
        format!(
            "Tarea {task_name} (Scheduled Task, {trigger}) -> {exe} --config \"{cfg}\" {sub}"
        )
    }
    #[cfg(not(target_os = "windows"))]
    {
        let unit_name = spec.systemd_unit_name();
        let scope = if spec.system_scope {
            "systemd system, multi-user.target"
        } else {
            "systemd user, default.target"
        };
        format!(
            "Servicio {unit_name} ({scope}, Restart=always) -> {exe} --config {cfg} {sub}"
        )
    }
}

/// Structured conflict error returned when installing a duplicate profile service already managed by `[agent]`.
#[derive(Debug, Clone, Serialize)]
pub struct InstallServiceConflict {
    pub code: i64,
    pub message: String,
    pub hint: String,
}

impl std::fmt::Display for InstallServiceConflict {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} (sugerencia: {})", self.message, self.hint)
    }
}

impl std::error::Error for InstallServiceConflict {}

/// Prevent installing a standalone `install-service --profile <p>` when `<p>` is already supervised
/// by `[agent].profiles`, unless `force` is explicitly set.
pub fn check_install_service_profile_conflict(
    cfg: &Config,
    profile: &str,
    force: bool,
) -> std::result::Result<(), InstallServiceConflict> {
    if !force
        && cfg
            .agent
            .as_ref()
            .is_some_and(|a| a.profiles.iter().any(|p| p == profile))
    {
        return Err(InstallServiceConflict {
            code: ERR_FORBIDDEN,
            message: format!(
                "El perfil '{profile}' ya está en [agent].profiles; solo instala --agent --system"
            ),
            hint: "install-service --agent --system".to_string(),
        });
    }
    Ok(())
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn resolve_systemd_unit_name(
    service_id: &str,
    kind: ServiceKind,
    service_name: Option<&str>,
) -> Result<String> {
    if let Some(raw) = service_name {
        let valid = validate_service_name(raw).map_err(|e| anyhow::anyhow!(e))?;
        return Ok(if valid.ends_with(".service") {
            valid
        } else {
            format!("{valid}.service")
        });
    }
    Ok(match kind {
        ServiceKind::Tunnel => format!("tetherctl-{service_id}.service"),
        ServiceKind::Watchdog => format!("tetherctl-watchdog-{service_id}.service"),
        ServiceKind::Agent => "tetherctl-agent.service".to_string(),
    })
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn resolve_windows_task_name(
    service_id: &str,
    kind: ServiceKind,
    service_name: Option<&str>,
) -> Result<String> {
    if let Some(raw) = service_name {
        let valid = validate_service_name(raw).map_err(|e| anyhow::anyhow!(e))?;
        return Ok(valid.strip_suffix(".service").unwrap_or(&valid).to_string());
    }
    Ok(match kind {
        ServiceKind::Tunnel => format!("TetherCtl-{service_id}"),
        ServiceKind::Watchdog => format!("TetherCtl-Watchdog-{service_id}"),
        ServiceKind::Agent => "TetherCtl-Agent".to_string(),
    })
}

/// Check whether an OS service / Windows Scheduled Task already exists.
pub fn service_exists(profile: &str, system_scope: bool, kind: ServiceKind) -> bool {
    service_exists_with_name(profile, system_scope, kind, None)
}

/// Check whether an OS service / Windows Scheduled Task (with optional custom `--service-name`) exists.
pub fn service_exists_with_name(
    profile: &str,
    system_scope: bool,
    kind: ServiceKind,
    service_name: Option<&str>,
) -> bool {
    let Ok(service_id) = (if kind == ServiceKind::Agent {
        Ok("agent".to_string())
    } else {
        sanitize_service_id(profile)
    }) else {
        return false;
    };

    #[cfg(target_os = "linux")]
    {
        let Ok(unit_name) = resolve_systemd_unit_name(&service_id, kind, service_name) else {
            return false;
        };
        systemd_unit_path(&unit_name, system_scope)
            .map(|p| p.exists())
            .unwrap_or(false)
    }
    #[cfg(target_os = "windows")]
    {
        let _ = system_scope;
        let Ok(task_name) = resolve_windows_task_name(&service_id, kind, service_name) else {
            return false;
        };
        std::process::Command::new("schtasks")
            .args(["/Query", "/TN", &task_name])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    {
        let _ = (service_id, system_scope, service_name);
        false
    }
}

/// Start an already-installed OS service / Windows Scheduled Task.
pub fn start_service(profile: &str, system_scope: bool, kind: ServiceKind) -> Result<()> {
    let service_id = if kind == ServiceKind::Agent {
        "agent".to_string()
    } else {
        sanitize_service_id(profile)?
    };

    #[cfg(target_os = "linux")]
    {
        let unit_name = resolve_systemd_unit_name(&service_id, kind, None)?;
        run_systemctl(&["start", &unit_name], system_scope)
    }
    #[cfg(target_os = "windows")]
    {
        let _ = system_scope;
        let task_name = resolve_windows_task_name(&service_id, kind, None)?;
        let out = std::process::Command::new("schtasks")
            .args(["/Run", "/TN", &task_name])
            .output()
            .context("No se pudo ejecutar schtasks /Run")?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr);
            let stdout = String::from_utf8_lossy(&out.stdout);
            bail!(
                "schtasks /Run falló para '{task_name}': {} {}",
                stderr.trim(),
                stdout.trim()
            );
        }
        Ok(())
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    {
        let _ = (service_id, system_scope);
        bail!("start_service solo está soportado en Linux (systemd) y Windows (Task Scheduler)");
    }
}

/// Remove redundant per-profile tunnel services for profiles already listed in `[agent].profiles`.
pub fn cleanup_conflicting_agent_profile_services(
    cfg: &Config,
    system_scope: bool,
) -> Vec<String> {
    let mut removed = Vec::new();
    let Some(agent) = cfg.agent.as_ref() else {
        return removed;
    };
    for prof in &agent.profiles {
        if service_exists(prof, system_scope, ServiceKind::Tunnel)
            && uninstall_service(prof, system_scope, ServiceKind::Tunnel).is_ok()
        {
            removed.push(prof.clone());
        }
    }
    removed
}

/// Install an OS service (systemd on Linux, Scheduled Task on Windows) or print the generated
/// configuration when `dry_run` is true.
pub fn install_service(
    profile: &str,
    config_path: &Path,
    system_scope: bool,
    kind: ServiceKind,
    target_probe: Option<(String, Vec<u16>)>,
    dry_run: bool,
) -> Result<()> {
    let spec = ServiceSpec::build(profile, config_path, system_scope, kind, target_probe)?;
    install_service_spec(&spec, dry_run)
}

/// Install an OS service from a pre-built `ServiceSpec` (including optional `--service-name`).
pub fn install_service_spec(spec: &ServiceSpec, dry_run: bool) -> Result<()> {
    if dry_run {
        println!("{}", render_service_definition(spec));
        return Ok(());
    }

    #[cfg(target_os = "linux")]
    {
        install_systemd_service(spec)
    }
    #[cfg(target_os = "windows")]
    {
        install_windows_task(spec)
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    {
        let _ = spec;
        bail!("install-service solo está soportado en Linux (systemd) y Windows (Task Scheduler)");
    }
}

/// Stop and remove the installed OS service for `profile` (or `agent`).
pub fn uninstall_service(profile: &str, system_scope: bool, kind: ServiceKind) -> Result<()> {
    uninstall_service_with_name(profile, system_scope, kind, None)
}

/// Stop and remove an installed OS service, resolving optional custom `--service-name`.
pub fn uninstall_service_with_name(
    profile: &str,
    system_scope: bool,
    kind: ServiceKind,
    service_name: Option<&str>,
) -> Result<()> {
    let service_id = if kind == ServiceKind::Agent {
        "agent".to_string()
    } else {
        sanitize_service_id(profile)?
    };

    #[cfg(target_os = "linux")]
    {
        let unit_name = resolve_systemd_unit_name(&service_id, kind, service_name)?;
        uninstall_systemd_unit(&unit_name, system_scope)
    }
    #[cfg(target_os = "windows")]
    {
        let _ = system_scope;
        let task_name = resolve_windows_task_name(&service_id, kind, service_name)?;
        uninstall_windows_task_by_name(&task_name)
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    {
        let _ = (service_id, system_scope, kind, service_name);
        bail!("uninstall-service solo está soportado en Linux (systemd) y Windows (Task Scheduler)");
    }
}

#[cfg(target_os = "linux")]
fn systemd_unit_path(unit_name: &str, system_scope: bool) -> Result<PathBuf> {
    if system_scope {
        Ok(PathBuf::from("/etc/systemd/system").join(unit_name))
    } else {
        let config_dir = dirs::config_dir()
            .context("No se pudo resolver ~/.config para la unidad systemd de usuario")?;
        Ok(config_dir.join("systemd").join("user").join(unit_name))
    }
}

#[cfg(target_os = "linux")]
fn run_systemctl(args: &[&str], system_scope: bool) -> Result<()> {
    let mut cmd = std::process::Command::new("systemctl");
    if !system_scope {
        cmd.arg("--user");
    }
    cmd.args(args);
    let output = cmd
        .output()
        .with_context(|| format!("No se pudo ejecutar systemctl {}", args.join(" ")))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!(
            "systemctl {} falló (código {:?}): {}",
            args.join(" "),
            output.status.code(),
            stderr.trim()
        );
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn install_systemd_service(spec: &ServiceSpec) -> Result<()> {
    let unit_name = spec.systemd_unit_name();
    let unit_path = systemd_unit_path(&unit_name, spec.system_scope)?;
    if let Some(parent) = unit_path.parent() {
        fs::create_dir_all(parent).with_context(|| {
            format!(
                "No se pudo crear el directorio systemd {}",
                parent.display()
            )
        })?;
    }

    let unit_content = render_systemd_unit(spec);
    fs::write(&unit_path, unit_content)
        .with_context(|| format!("No se pudo escribir {}", unit_path.display()))?;

    run_systemctl(&["daemon-reload"], spec.system_scope)?;
    run_systemctl(&["enable", "--now", &unit_name], spec.system_scope)?;

    println!("Servicio systemd instalado y habilitado: {}", unit_path.display());
    if !spec.system_scope {
        let user_opt = std::env::var("USER")
            .ok()
            .filter(|u| !u.trim().is_empty())
            .or_else(|| std::env::var("LOGNAME").ok().filter(|u| !u.trim().is_empty()));
        let linger_ok = if let Some(user) = user_opt {
            std::process::Command::new("loginctl")
                .args(["enable-linger", user.trim()])
                .output()
                .is_ok_and(|o| o.status.success())
        } else {
            false
        };
        if linger_ok {
            println!(
                "Linger habilitado automáticamente para el usuario actual: el servicio arrancará incluso antes del login gráfico tras reiniciar."
            );
        } else {
            println!(
                "Nota: para que servicios de usuario inicien sin sesión activa tras reiniciar, ejecuta: loginctl enable-linger $USER"
            );
        }
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn uninstall_systemd_unit(unit_name: &str, system_scope: bool) -> Result<()> {
    let unit_path = systemd_unit_path(unit_name, system_scope)?;

    let _ = run_systemctl(&["disable", "--now", unit_name], system_scope);
    if unit_path.exists() {
        fs::remove_file(&unit_path)
            .with_context(|| format!("No se pudo eliminar {}", unit_path.display()))?;
    }
    let dropin_dir = PathBuf::from(format!("{}.d", unit_path.display()));
    let override_path = dropin_dir.join("override.conf");
    if override_path.exists() {
        let _ = fs::remove_file(&override_path);
        let _ = fs::remove_dir(&dropin_dir);
    }
    run_systemctl(&["daemon-reload"], system_scope)?;
    println!("Servicio systemd eliminado: {unit_name}");
    Ok(())
}

#[cfg(target_os = "windows")]
fn install_windows_task(spec: &ServiceSpec) -> Result<()> {
    let task_name = spec.windows_task_name();
    let xml = render_windows_task_xml(spec);
    let tmp_xml = std::env::temp_dir().join(format!("{task_name}.xml"));

    let mut utf16_bytes = vec![0xFFu8, 0xFEu8];
    for unit in xml.encode_utf16() {
        utf16_bytes.extend_from_slice(&unit.to_le_bytes());
    }
    fs::write(&tmp_xml, utf16_bytes)?;

    let create_out = std::process::Command::new("schtasks")
        .args([
            "/Create",
            "/TN",
            &task_name,
            "/XML",
            &tmp_xml.to_string_lossy(),
            "/F",
        ])
        .output()
        .context("No se pudo ejecutar schtasks /Create")?;
    let _ = fs::remove_file(&tmp_xml);

    if !create_out.status.success() {
        let stderr = String::from_utf8_lossy(&create_out.stderr);
        let stdout = String::from_utf8_lossy(&create_out.stdout);
        bail!(
            "schtasks /Create falló: {} {}",
            stderr.trim(),
            stdout.trim()
        );
    }

    let _ = std::process::Command::new("schtasks")
        .args(["/Run", "/TN", &task_name])
        .output();

    println!("Tarea programada de Windows instalada: {task_name}");
    Ok(())
}

#[cfg(target_os = "windows")]
fn uninstall_windows_task_by_name(task_name: &str) -> Result<()> {
    let _ = std::process::Command::new("schtasks")
        .args(["/End", "/TN", task_name])
        .output();

    let out = std::process::Command::new("schtasks")
        .args(["/Delete", "/TN", task_name, "/F"])
        .output()
        .context("No se pudo ejecutar schtasks /Delete")?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        bail!("schtasks /Delete falló: {}", stderr.trim());
    }
    println!("Tarea programada de Windows eliminada: {task_name}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_spec(system_scope: bool, kind: ServiceKind) -> ServiceSpec {
        ServiceSpec {
            profile: "lab-http".to_string(),
            service_id: if kind == ServiceKind::Agent {
                "agent".to_string()
            } else {
                "lab-http".to_string()
            },
            custom_service_name: None,
            kind,
            exe_path: PathBuf::from("/usr/local/bin/tetherctl"),
            config_path: PathBuf::from("/etc/tetherctl/tether.toml"),
            system_scope,
            working_dir: PathBuf::from("/etc/tetherctl"),
            ssh_host: Some("203.0.113.10".to_string()),
            ssh_ports: vec![443, 8080, 22],
        }
    }

    #[test]
    fn renders_systemd_tunnel_watchdog_and_agent_units() {
        let user_unit = render_systemd_unit(&test_spec(false, ServiceKind::Tunnel));
        assert!(user_unit.contains("After=network-online.target"));
        assert!(user_unit.contains("Restart=always"));
        assert!(user_unit.contains("WantedBy=default.target"));
        assert!(user_unit.contains("ExecStartPre=-/bin/sh -c 'command -v nc >/dev/null 2>&1 || exit 0;"));
        assert!(user_unit.contains("for p in 443 8080 22; do nc -z -w 2 203.0.113.10 \"$p\" && exit 0;"));
        assert!(user_unit.contains("up --profile lab-http"));

        let mut auto_spec = test_spec(false, ServiceKind::Tunnel);
        auto_spec.ssh_host = Some("auto".to_string());
        let auto_unit = render_systemd_unit(&auto_spec);
        assert!(!auto_unit.contains("ExecStartPre"));

        let wd_unit = render_systemd_unit(&test_spec(true, ServiceKind::Watchdog));
        assert!(wd_unit.contains("WantedBy=multi-user.target"));
        assert!(!wd_unit.contains("ExecStartPre"));
        assert!(wd_unit.contains("cloud watchdog --profile lab-http"));

        let ag_unit = render_systemd_unit(&test_spec(true, ServiceKind::Agent));
        assert!(ag_unit.contains("ExecStartPre=-/bin/sh -c 'command -v nc >/dev/null 2>&1 || exit 0;"));
        assert!(ag_unit.contains("ExecStart=/usr/local/bin/tetherctl --config /etc/tetherctl/tether.toml agent"));
    }

    #[test]
    fn renders_windows_task_xml_for_tunnel_watchdog_and_agent() {
        let mut sys_spec = test_spec(true, ServiceKind::Tunnel);
        sys_spec.exe_path = PathBuf::from(r"C:\Program Files\tetherctl\tetherctl.exe");
        sys_spec.config_path = PathBuf::from(r"C:\tetherctl\tether.toml");
        sys_spec.working_dir = PathBuf::from(r"C:\tetherctl");

        let sys_xml = render_windows_task_xml(&sys_spec);
        assert!(sys_xml.contains("<BootTrigger>"));
        assert!(sys_xml.contains("<LogonType>S4U</LogonType>"));
        assert!(sys_xml.contains("<ExecutionTimeLimit>PT0S</ExecutionTimeLimit>"));

        let ag_xml = render_windows_task_xml(&test_spec(true, ServiceKind::Agent));
        assert!(ag_xml.contains("agent</Arguments>"));
    }

    #[test]
    fn sanitizes_service_id_and_escapes_xml() {
        assert_eq!(sanitize_service_id("lab.http/01").unwrap(), "lab-http-01");
        assert!(sanitize_service_id("   ").is_err());
        assert_eq!(xml_escape("a&b<c>\"d'"), "a&amp;b&lt;c&gt;&quot;d&apos;");
    }

    #[test]
    fn install_service_profile_in_agent_profiles_returns_forbidden_with_hint() {
        let cfg = Config {
            agent: Some(crate::config::AgentConfig {
                profiles: vec!["visionweb-rev".to_string()],
                ..Default::default()
            }),
            ..Default::default()
        };

        let err = check_install_service_profile_conflict(&cfg, "visionweb-rev", false)
            .expect_err("Debe bloquear perfil duplicado bajo [agent].profiles");
        assert_eq!(err.code, ERR_FORBIDDEN);
        assert_eq!(err.hint, "install-service --agent --system");
        assert!(err.message.contains("visionweb-rev"));

        // With --force, override is allowed cleanly.
        assert!(check_install_service_profile_conflict(&cfg, "visionweb-rev", true).is_ok());

        // Concise summary stays readable and single-line.
        let summary = render_service_summary(&test_spec(true, ServiceKind::Agent));
        assert!(summary.contains("agent"));
        assert!(summary.contains("->"));
    }

    #[test]
    fn validate_service_name_accepts_valid_and_rejects_invalid() {
        assert_eq!(validate_service_name("tetherctl-agent").unwrap(), "tetherctl-agent");
        assert_eq!(validate_service_name("tetherctl-lab1").unwrap(), "tetherctl-lab1");
        assert_eq!(validate_service_name("my.svc_01:a").unwrap(), "my.svc_01:a");

        for bad in ["", "   ", "bad name", "../etc", "a/b", r"a\b", "-bad", ".bad"] {
            assert!(
                validate_service_name(bad).is_err(),
                "Debía rechazar '{bad}'"
            );
        }

        let custom = test_spec(true, ServiceKind::Agent)
            .with_service_name(Some("tetherctl-lab1"))
            .unwrap();
        assert_eq!(custom.systemd_unit_name(), "tetherctl-lab1.service");
        assert_eq!(custom.windows_task_name(), "tetherctl-lab1");
    }
}
