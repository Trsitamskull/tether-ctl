mod agent;
mod cli;
mod cloud;
mod config;
mod diag;
mod health;
mod remote;
mod report;
mod rpc;
mod service;
mod setup;
mod ssh;
mod supervisor;
mod tui;
mod update;

use std::io::{IsTerminal as _, Write as _};
use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

use anyhow::{Result, bail};
use chrono::Utc;
use clap::Parser;
use comfy_table::{Cell, ContentArrangement, Table, presets::UTF8_FULL_CONDENSED};
use tracing_subscriber::EnvFilter;
use tracing_subscriber::fmt::writer::MakeWriterExt;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use crate::agent::run_agent;
use crate::cli::{
    Cli, CloudCommands, Commands, DiagCommands, RemoteCommands, RemoteDiagSubcommands,
    SessionCommands,
};
use crate::cloud::{
    BILLING_WARNING, CloudStateStore, Provider, build_vultr_provider, cfg_control_ports_for_profile,
    cloud_adopt_with_provider, cloud_create_with_provider, cloud_destroy_with_provider,
    cloud_reap_with_provider, cloud_recreate_with_provider, cloud_update_dns, run_cloud_watchdog,
    session_start, session_stop,
};
use crate::config::{Config, ProfileConfig, SshBackend, TunnelMode};
use crate::diag::{
    clear_diag_snapshots, collect_diag_snapshot, export_diag_bundle, import_diag_bundle,
    load_latest_snapshot,
};
use crate::health::{HealthResult, check_health};
use crate::remote::{call_remote_rpc, list_configured_endpoints, resolve_remote_target};
use crate::report::{build_report, render_markdown, write_reports};
use crate::service::{
    ServiceKind, ServiceSpec, check_install_service_profile_conflict,
    cleanup_conflicting_agent_profile_services, install_service, install_service_spec,
    render_service_definition, render_service_summary, service_exists, start_service,
    uninstall_service_with_name,
};
use crate::setup::{
    PlannedServiceTarget, SetupArgs, SetupControllerArgs, plan_setup_service, run_setup,
    run_setup_controller,
};
use crate::update::UpdateOptions;
use crate::supervisor::{
    CheckStatus, ProfileRuntimeState, RotatingLogWriter, SanitizedError, StateStore, TunnelState,
    clean_local_state, effective_control_channel_connected, format_duration, load_or_default_state,
    repair_profile, resolve_effective_profile, rotate_default_log_now, run_attach, run_doctor,
    run_supervisor, validate_profile_for_up,
};

#[tokio::main]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    let is_tui_mode = (cli.command.is_none() && !cli.no_tui)
        || matches!(cli.command, Some(Commands::Tui { .. }))
        || matches!(cli.command, Some(Commands::Status { tui: true, .. }));
    init_logging(&cli.log, is_tui_mode);

    match run(cli).await {
        Ok(code) => code,
        Err(err) => {
            eprintln!("Error: {err:#}");
            ExitCode::FAILURE
        }
    }
}

fn init_logging(level: &str, tui_mode: bool) {
    let filter = EnvFilter::try_new(level).unwrap_or_else(|_| EnvFilter::new("info"));
    let rotating = RotatingLogWriter::open_default();

    if tui_mode {
        let _ = tracing_subscriber::fmt()
            .with_env_filter(filter)
            .with_writer(rotating)
            .with_ansi(false)
            .with_target(false)
            .try_init();
    } else {
        let combined = rotating.and(std::io::stderr);
        let _ = tracing_subscriber::fmt()
            .with_env_filter(filter)
            .with_writer(combined)
            .with_ansi(false)
            .with_target(false)
            .try_init();
    }
}

async fn run(cli: Cli) -> Result<ExitCode> {
    let command = match cli.command {
        Some(cmd) => cmd,
        None if cli.no_tui => Commands::Status {
            tui: false,
            json: false,
            profile: None,
            refresh_secs: 2,
        },
        None => Commands::Tui {
            profile: None,
            refresh_secs: 2,
        },
    };

    match command {
        Commands::Tui {
            profile,
            refresh_secs,
        } => {
            let cfg = if cli.config.exists() {
                Config::load(&cli.config)?
            } else {
                Config::default()
            };
            if let Some(ref p) = profile {
                let _ = cfg.get_profile(Some(p))?;
            }
            tui::run_tui(cli.config, cfg, profile, refresh_secs).await?;
            Ok(ExitCode::SUCCESS)
        }

        Commands::Up {
            profile,
            system,
            yes,
        } => {
            let cfg = Config::load(&cli.config)?;
            let (name, prof) = cfg.get_profile(profile.as_deref())?;
            validate_profile_for_up(prof)?;
            if system {
                let (_, planned) = plan_setup_service(&cfg, Some(name))?;
                match planned {
                    PlannedServiceTarget::Agent { .. } => {
                        let ag = cfg.require_agent()?;
                        if !service_exists("agent", true, ServiceKind::Agent) {
                            if !yes && std::io::stdin().is_terminal() {
                                confirm_interactive(&format!(
                                    "'{name}' pertenece a [agent].profiles. ¿Instalar e iniciar servicio del agente (--system)?"
                                ))?;
                            }
                            let _ = cleanup_conflicting_agent_profile_services(&cfg, true);
                            install_service(
                                "agent",
                                &cli.config,
                                true,
                                ServiceKind::Agent,
                                Some((
                                    ag.ssh_host.clone(),
                                    ag.effective_tunnel_ports(&cfg.profiles),
                                )),
                                false,
                            )?;
                        }
                        start_service("agent", true, ServiceKind::Agent)?;
                        println!(
                            "Servicio de agente iniciado (supervisa '{name}'); esperando 5s para leer estado..."
                        );
                    }
                    PlannedServiceTarget::Profile(p) => {
                        if !service_exists(&p, true, ServiceKind::Tunnel) {
                            if !yes && std::io::stdin().is_terminal() {
                                confirm_interactive(&format!(
                                    "¿Instalar e iniciar servicio persistente para '{p}' (--system)?"
                                ))?;
                            }
                            install_service(
                                &p,
                                &cli.config,
                                true,
                                ServiceKind::Tunnel,
                                Some((prof.ssh_host.clone(), prof.effective_tunnel_ports())),
                                false,
                            )?;
                        }
                        start_service(&p, true, ServiceKind::Tunnel)?;
                        println!(
                            "Servicio para perfil '{p}' iniciado; esperando 5s para leer estado..."
                        );
                    }
                }
                tokio::time::sleep(Duration::from_secs(5)).await;
                print_status_table(&cfg, Some(name));
                return Ok(ExitCode::SUCCESS);
            }

            println!(
                "Iniciando túnel '{}' (modo: {}, {}, local: {}, remoto: {}, backend: {})...",
                name,
                prof.mode,
                prof.lifecycle_mode_label(),
                prof.local_bind,
                prof.remote_bind,
                prof.backend
            );
            run_supervisor(&cli.config, name, prof).await?;
            Ok(ExitCode::SUCCESS)
        }

        Commands::Setup {
            profile,
            token,
            token_file,
            key_from,
            system,
            standard_paths,
            service_name,
            force,
            yes,
            json,
        } => {
            run_setup(SetupArgs {
                config_path: cli.config,
                profile,
                token,
                token_file,
                key_from,
                system,
                standard_paths,
                service_name,
                force,
                yes,
                json,
            })
            .await
        }

        Commands::SetupController {
            endpoint,
            vps,
            vps_user,
            identity,
            known_hosts,
            control_port,
            token,
            token_file,
            local_bind,
            remote_bind,
            health_url,
            remote_agent,
            web_only,
            install_service,
            system,
            yes,
            json,
        } => {
            run_setup_controller(SetupControllerArgs {
                config_path: cli.config,
                endpoint,
                vps,
                vps_user,
                identity,
                known_hosts,
                control_port,
                token,
                token_file,
                local_bind,
                remote_bind,
                health_url,
                remote_agent,
                web_only,
                install_service,
                system,
                yes,
                json,
            })
            .await
        }

        Commands::Attach {
            profile,
            wait,
            timeout,
        } => {
            let cfg = Config::load(&cli.config)?;
            let (name, prof) = cfg.get_profile(profile.as_deref())?;
            run_attach(&cli.config, name, prof, wait, timeout).await?;
            Ok(ExitCode::SUCCESS)
        }

        Commands::Doctor {
            profile,
            skip_network,
            json,
        } => {
            let cfg = Config::load(&cli.config)?;
            let (name, _) = cfg.get_profile(profile.as_deref())?;
            let rep = run_doctor(&cli.config, &cfg, name, skip_network).await;
            if json {
                println!("{}", serde_json::to_string_pretty(&rep)?);
            } else {
                println!("Diagnóstico preflight para '{}':", rep.profile);
                for chk in &rep.checks {
                    let tag = match chk.status {
                        CheckStatus::Pass => "PASS",
                        CheckStatus::Warn => "WARN",
                        CheckStatus::Fail => "FAIL",
                    };
                    println!("  [{tag}] {:14} {}", chk.name, chk.detail);
                }
                if !rep.suggested_actions.is_empty() {
                    println!("Acciones sugeridas:");
                    for act in &rep.suggested_actions {
                        println!("  - {act}");
                    }
                }
                println!(
                    "Resultado general: {}",
                    if rep.ok { "OK" } else { "CON ERRORES" }
                );
            }
            if rep.ok {
                Ok(ExitCode::SUCCESS)
            } else {
                Ok(ExitCode::FAILURE)
            }
        }

        Commands::Agent => {
            let cfg = Config::load(&cli.config)?;
            run_agent(&cli.config, cfg).await
        }

        Commands::Diag { action } => handle_diag_command(&cli.config, action).await,

        Commands::Remote {
            endpoint,
            profile,
            action,
        } => handle_remote_command(&cli.config, endpoint, profile, action).await,

        Commands::Init { out } => {
            run_init_wizard(&out)?;
            Ok(ExitCode::SUCCESS)
        }

        Commands::Clean { profile, all, yes } => {
            if !all && profile.is_none() {
                bail!("Debes especificar --profile <nombre> o --all.");
            }
            if !yes {
                let target_desc = if all {
                    "todos los estados y logs locales".to_string()
                } else {
                    format!(
                        "el estado y logs locales del perfil '{}'",
                        profile.as_deref().unwrap_or_default()
                    )
                };
                confirm_interactive(&format!(
                    "¿Eliminar {target_desc}? (No afecta instancias cloud)"
                ))?;
            }
            let removed = clean_local_state(profile.as_deref(), all)?;
            if removed.is_empty() {
                println!("No se encontraron archivos locales que limpiar.");
            } else {
                println!("Archivos locales eliminados ({}):", removed.len());
                for p in removed {
                    println!("  - {}", p.display());
                }
            }
            Ok(ExitCode::SUCCESS)
        }

        Commands::RotateLog { json } => {
            let rep = rotate_default_log_now()?;
            if json {
                println!("{}", serde_json::to_string_pretty(&rep)?);
            } else if rep.rotated {
                println!(
                    "Log rotado: {} ({} bytes) -> {}",
                    rep.log_path,
                    rep.previous_bytes,
                    rep.backup_path.as_deref().unwrap_or("-")
                );
            } else {
                println!(
                    "No había archivo de log activo en {}; no se rotó nada.",
                    rep.log_path
                );
            }
            Ok(ExitCode::SUCCESS)
        }

        Commands::Repair {
            profile,
            reset_known_hosts,
            dry_run,
            yes,
            json,
        } => {
            let cfg = Config::load(&cli.config)?;
            let (name, prof) = cfg.get_profile(profile.as_deref())?;
            let apply = !dry_run && yes;
            let rep = repair_profile(name, prof, reset_known_hosts, apply)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&rep)?);
            } else {
                let mode_lbl = if rep.dry_run {
                    "VISTA PREVIA (sin cambios)"
                } else {
                    "APLICADO"
                };
                println!("Reparación local para '{}' [{mode_lbl}]:", rep.profile);
                if rep.findings.is_empty() {
                    println!("  [OK] No se encontraron anomalías en estado, lockfiles ni agente.");
                } else {
                    for f in &rep.findings {
                        println!("  [{}] {}: {}", f.severity.to_uppercase(), f.kind, f.detail);
                    }
                }
                if !rep.actions_taken.is_empty() {
                    println!("Acciones aplicadas:");
                    for a in &rep.actions_taken {
                        println!("  - {a}");
                    }
                } else if rep.dry_run && !rep.findings.is_empty() {
                    println!("Nota: pasa `--yes` (sin `--dry-run`) para aplicar las correcciones.");
                }
                for step in &rep.suggested_next_steps {
                    println!("Siguiente paso: {step}");
                }
            }
            Ok(ExitCode::SUCCESS)
        }

        Commands::Update {
            check,
            version,
            force,
            from_dir,
            yes,
            json,
        } => {
            if json && !check && !yes {
                bail!("En modo `--json` sin `--check` debes pasar `--yes` para confirmar.");
            }
            let rep = crate::update::run_update(
                UpdateOptions {
                    check,
                    version,
                    force,
                    from_dir,
                    yes,
                },
                |msg| confirm_interactive(msg),
            )
            .await?;

            if json {
                println!("{}", serde_json::to_string_pretty(&rep)?);
            } else if rep.dry_run_check {
                if crate::update::is_newer_version(&rep.current_version, &rep.target_version) {
                    println!(
                        "Actualización disponible: v{} -> v{}",
                        rep.current_version, rep.target_version
                    );
                    println!("Release: {}", rep.source);
                    println!("Ejecuta `tetherctl update` para descargar, verificar SHA-256 e instalar.");
                } else {
                    println!(
                        "Ya estás en la última versión disponible (v{}).",
                        rep.current_version
                    );
                }
            } else if rep.updated {
                println!(
                    "Actualizado correctamente: v{} -> v{}",
                    rep.current_version, rep.installed_version
                );
                println!("  Binario: {}", rep.binary_path);
                println!("  SHA-256: {}", rep.sha256);
                if let Some(hint) = rep.service_restart_hint {
                    println!("  Nota: {hint}");
                }
            } else {
                println!(
                    "Sin cambios: ya estás usando v{} (última en GitHub: v{}). Usa `--force` para reinstalar.",
                    rep.current_version, rep.target_version
                );
            }
            Ok(ExitCode::SUCCESS)
        }

        Commands::Status {
            tui: use_tui,
            json,
            profile,
            refresh_secs,
        } => {
            let cfg = Config::load(&cli.config)?;
            if let Some(ref p) = profile {
                let _ = cfg.get_profile(Some(p))?;
            }
            if use_tui {
                tui::run_tui(cli.config, cfg, profile, refresh_secs).await?;
            } else if json {
                print_status_json(&cfg, profile.as_deref())?;
            } else {
                print_status_table(&cfg, profile.as_deref());
            }
            Ok(ExitCode::SUCCESS)
        }

        Commands::Health { profile, json } => {
            let cfg = Config::load(&cli.config)?;
            let (name, prof) = cfg.get_profile(profile.as_deref())?;
            let url = prof.effective_health_url();
            let res = check_health(&url, Duration::from_secs(10)).await;

            if json {
                println!("{}", serde_json::to_string_pretty(&res)?);
            } else {
                print_health_summary(name, &res);
            }

            if res.reachable {
                Ok(ExitCode::SUCCESS)
            } else {
                Ok(ExitCode::from(2))
            }
        }

        Commands::Report {
            profile,
            out,
            json,
            no_probe,
            pru_id,
        } => {
            let cfg = Config::load(&cli.config)?;
            let (name, prof) = cfg.get_profile(profile.as_deref())?;
            let store = StateStore::default_store();
            let cloud_store = CloudStateStore::default_store();
            let runtime = load_or_default_state(&store, name, prof);
            let cloud_state = cloud_store.load_state(name);

            let fresh_health = if no_probe {
                None
            } else {
                Some(check_health(&prof.effective_health_url(), Duration::from_secs(10)).await)
            };

            let report = build_report(
                name,
                prof,
                &runtime,
                cloud_state.as_ref(),
                fresh_health,
                pru_id.as_deref(),
            );
            if out.is_none() && json.is_none() {
                println!("{}", render_markdown(&report));
            } else {
                write_reports(&report, out.as_deref(), json.as_deref())?;
                if let Some(p) = out {
                    println!("Reporte Markdown escrito en: {}", p.display());
                }
                if let Some(p) = json {
                    println!("Reporte JSON escrito en: {}", p.display());
                }
            }
            Ok(ExitCode::SUCCESS)
        }

        Commands::InstallService {
            profile,
            system,
            watchdog,
            agent,
            service_name,
            dry_run,
            force,
            print_xml,
            yes,
            json,
        } => {
            let cfg = Config::load(&cli.config)?;
            let (kind, name, target_probe) = if agent {
                let ag = cfg.require_agent()?;
                if !dry_run {
                    if force || yes {
                        let removed = cleanup_conflicting_agent_profile_services(&cfg, system);
                        if !removed.is_empty() {
                            eprintln!(
                                "Servicios de perfil redundantes eliminados (ahora supervisados por el agente): {}",
                                removed.join(", ")
                            );
                        }
                    } else {
                        let existing_dups: Vec<&str> = ag
                            .profiles
                            .iter()
                            .filter(|p| service_exists(p, system, ServiceKind::Tunnel))
                            .map(String::as_str)
                            .collect();
                        if !existing_dups.is_empty() {
                            eprintln!(
                                "AVISO: ya existen servicios separados para [{}] que compiten con el agente. Usa --force (o `uninstall-service --profile <p>`) para retirarlos automáticamente.",
                                existing_dups.join(", ")
                            );
                        }
                    }
                }
                (
                    ServiceKind::Agent,
                    "agent",
                    Some((
                        ag.ssh_host.clone(),
                        ag.effective_tunnel_ports(&cfg.profiles),
                    )),
                )
            } else if watchdog {
                let (n, _) = cfg.get_profile(profile.as_deref())?;
                (ServiceKind::Watchdog, n, None)
            } else {
                let (n, prof) = cfg.get_profile(profile.as_deref())?;
                if let Err(conflict) = check_install_service_profile_conflict(&cfg, n, force) {
                    if json {
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&serde_json::json!({
                                "error": conflict
                            }))?
                        );
                    } else {
                        eprintln!("Error ({}): {}", conflict.code, conflict.message);
                        eprintln!("Sugerencia: usa `{}` (o --force si realmente deseas omitir esta guardia).", conflict.hint);
                    }
                    return Ok(ExitCode::FAILURE);
                }
                (
                    ServiceKind::Tunnel,
                    n,
                    Some((prof.ssh_host.clone(), prof.effective_tunnel_ports())),
                )
            };

            let spec = ServiceSpec::build(name, &cli.config, system, kind, target_probe)?
                .with_service_name(service_name.as_deref())?;
            let summary = render_service_summary(&spec);
            if dry_run {
                if print_xml {
                    println!("{}", render_service_definition(&spec));
                } else if json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&serde_json::json!({
                            "dry_run": true,
                            "summary": summary,
                            "target": name,
                            "system": system,
                        }))?
                    );
                } else {
                    println!("{summary}");
                    println!("(Usa --dry-run --print-xml para ver la definición completa del servicio)");
                }
                return Ok(ExitCode::SUCCESS);
            }

            println!("{summary}");
            if system && !yes && std::io::stdin().is_terminal() {
                confirm_interactive("¿Continuar con la instalación del servicio del sistema?")?;
            }
            install_service_spec(&spec, false)?;
            Ok(ExitCode::SUCCESS)
        }

        Commands::UninstallService {
            profile,
            system,
            watchdog,
            agent,
            service_name,
        } => {
            let cfg = Config::load(&cli.config)?;
            let (kind, name) = if agent {
                (ServiceKind::Agent, "agent")
            } else if watchdog {
                let (n, _) = cfg.get_profile(profile.as_deref())?;
                (ServiceKind::Watchdog, n)
            } else {
                let (n, _) = cfg.get_profile(profile.as_deref())?;
                (ServiceKind::Tunnel, n)
            };
            uninstall_service_with_name(name, system, kind, service_name.as_deref())?;
            Ok(ExitCode::SUCCESS)
        }

        Commands::Cloud { action } => handle_cloud_command(&cli.config, action).await,

        Commands::Session { action } => handle_session_command(&cli.config, action).await,

        Commands::Worker { profile } => {
            let cfg = Config::load(&cli.config)?;
            let (name, prof) = cfg.get_profile(Some(&profile))?;
            let resolved = resolve_effective_profile(name, prof).await?;
            match resolved.backend {
                SshBackend::Russh => ssh::run_russh_tunnel(&resolved).await?,
                SshBackend::Openssh => {
                    bail!("El modo _worker interno solo aplica al backend russh");
                }
            }
            Ok(ExitCode::SUCCESS)
        }
    }
}

async fn handle_remote_command(
    config_path: &Path,
    default_endpoint: Option<String>,
    default_profile: Option<String>,
    action: RemoteCommands,
) -> Result<ExitCode> {
    let cfg = Config::load(config_path)?;
    match action {
        RemoteCommands::List { json } => {
            let endpoints = list_configured_endpoints(&cfg);
            if json {
                println!("{}", serde_json::to_string_pretty(&endpoints)?);
            } else if endpoints.is_empty() {
                println!("No hay endpoints configurados en [endpoints] ni [remote_endpoints].");
            } else {
                let mut table = Table::new();
                table.load_style(UTF8_FULL_CONDENSED);
                table.set_header(["ENDPOINT", "SSH_HOST", "SSH_PORT", "CONTROL_PORT", "TOKEN_ENV"]);
                for ep in endpoints {
                    table.add_row([
                        Cell::new(ep.name),
                        Cell::new(ep.ssh_host),
                        Cell::new(ep.ssh_port.to_string()),
                        Cell::new(ep.control_port.to_string()),
                        Cell::new(ep.token_env),
                    ]);
                }
                println!("{table}");
            }
            Ok(ExitCode::SUCCESS)
        }
        RemoteCommands::Status {
            endpoint,
            profile,
            json,
        } => {
            let ep = endpoint.or(default_endpoint);
            let prof = profile.or(default_profile);
            let target = resolve_remote_target(&cfg, ep.as_deref(), prof.as_deref())?;
            let res = call_remote_rpc(&target, "status", serde_json::json!({"profile": prof}))
                .await?;
            print_remote_value(&res, json)?;
            Ok(ExitCode::SUCCESS)
        }
        RemoteCommands::Start {
            endpoint,
            profile,
            json,
        } => {
            let ep = endpoint.or(default_endpoint);
            let prof = profile.or(default_profile);
            let target = resolve_remote_target(&cfg, ep.as_deref(), prof.as_deref())?;
            let res = call_remote_rpc(&target, "start", serde_json::json!({"profile": prof}))
                .await?;
            print_remote_value(&res, json)?;
            Ok(ExitCode::SUCCESS)
        }
        RemoteCommands::Stop {
            endpoint,
            profile,
            json,
        } => {
            let ep = endpoint.or(default_endpoint);
            let prof = profile.or(default_profile);
            let target = resolve_remote_target(&cfg, ep.as_deref(), prof.as_deref())?;
            let res = call_remote_rpc(&target, "stop", serde_json::json!({"profile": prof}))
                .await?;
            print_remote_value(&res, json)?;
            Ok(ExitCode::SUCCESS)
        }
        RemoteCommands::Health {
            endpoint,
            profile,
            json,
        } => {
            let ep = endpoint.or(default_endpoint);
            let prof = profile.or(default_profile);
            let target = resolve_remote_target(&cfg, ep.as_deref(), prof.as_deref())?;
            let res = call_remote_rpc(&target, "health", serde_json::json!({"profile": prof}))
                .await?;
            print_remote_value(&res, json)?;
            Ok(ExitCode::SUCCESS)
        }
        RemoteCommands::Logs {
            endpoint,
            tail,
            json,
        } => {
            let ep = endpoint.or(default_endpoint);
            let target =
                resolve_remote_target(&cfg, ep.as_deref(), default_profile.as_deref())?;
            let res = call_remote_rpc(&target, "logs", serde_json::json!({"tail": tail})).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&res)?);
            } else if let Some(lines) = res.get("lines").and_then(serde_json::Value::as_array) {
                for l in lines {
                    if let Some(txt) = l.as_str() {
                        println!("{txt}");
                    }
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        RemoteCommands::Report {
            endpoint,
            profile,
            pru_id,
            json,
        } => {
            let ep = endpoint.or(default_endpoint);
            let prof = profile.or(default_profile);
            let target = resolve_remote_target(&cfg, ep.as_deref(), prof.as_deref())?;
            let res = call_remote_rpc(
                &target,
                "report",
                serde_json::json!({"profile": prof, "pru_id": pru_id}),
            )
            .await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&res)?);
            } else if let Some(md) = res.get("markdown").and_then(serde_json::Value::as_str) {
                println!("{md}");
            } else {
                println!("{}", serde_json::to_string_pretty(&res)?);
            }
            Ok(ExitCode::SUCCESS)
        }
        RemoteCommands::SetHost {
            endpoint,
            profile,
            host,
            port,
            json,
        } => {
            let ep = endpoint.or(default_endpoint);
            let prof = profile.or(default_profile);
            let target = resolve_remote_target(&cfg, ep.as_deref(), prof.as_deref())?;
            let res = call_remote_rpc(
                &target,
                "set_host",
                serde_json::json!({"profile": prof, "host": host, "port": port}),
            )
            .await?;
            print_remote_value(&res, json)?;
            Ok(ExitCode::SUCCESS)
        }
        RemoteCommands::DestroyCloud {
            endpoint,
            profile,
            yes,
            json,
        } => {
            if !yes {
                confirm_interactive(
                    "¿Confirmas solicitar al endpoint remoto que DESTRUYA su instancia cloud?",
                )?;
            }
            let ep = endpoint.or(default_endpoint);
            let prof = profile.or(default_profile);
            let target = resolve_remote_target(&cfg, ep.as_deref(), prof.as_deref())?;
            let res = call_remote_rpc(
                &target,
                "destroy_cloud",
                serde_json::json!({"profile": prof}),
            )
            .await?;
            print_remote_value(&res, json)?;
            Ok(ExitCode::SUCCESS)
        }
        RemoteCommands::Doctor {
            endpoint,
            profile,
            json,
        } => {
            let ep = endpoint.or(default_endpoint);
            let prof = profile.or(default_profile);
            let target = resolve_remote_target(&cfg, ep.as_deref(), prof.as_deref())?;
            let res =
                call_remote_rpc(&target, "doctor", serde_json::json!({"profile": prof})).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&res)?);
            } else if let Ok(rep) = serde_json::from_value::<crate::supervisor::DoctorReport>(res.clone()) {
                print_doctor_report(&rep);
                return Ok(if rep.ok { ExitCode::SUCCESS } else { ExitCode::FAILURE });
            } else {
                print_remote_value(&res, true)?;
            }
            Ok(ExitCode::SUCCESS)
        }
        RemoteCommands::Diag {
            endpoint,
            profile,
            latest,
            collect,
            json,
            sub,
        } => {
            if let Some(RemoteDiagSubcommands::Pull {
                endpoint: sub_ep,
                profile: sub_prof,
                out,
                json: sub_json,
            }) = sub
            {
                let ep = sub_ep.or(endpoint).or(default_endpoint);
                let prof = sub_prof.or(profile).or(default_profile);
                let target = resolve_remote_target(&cfg, ep.as_deref(), prof.as_deref())?;
                let res =
                    call_remote_rpc(&target, "diag_pull", serde_json::json!({"profile": prof}))
                        .await?;
                let b64 = res
                    .get("archive_b64")
                    .and_then(serde_json::Value::as_str)
                    .ok_or_else(|| anyhow::anyhow!("El agente no devolvió archive_b64"))?;
                let raw = BASE64.decode(b64)?;
                std::fs::create_dir_all(&out)?;
                let bundle_path = out.join("diag-remote.tar.gz");
                std::fs::write(&bundle_path, &raw)?;
                let imported = import_diag_bundle(&bundle_path)?;
                if sub_json || json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&serde_json::json!({
                            "bundle": bundle_path.display().to_string(),
                            "summary": imported,
                        }))?
                    );
                } else {
                    println!(
                        "Paquete diagnóstico remoto guardado en {} (checksums verificados: {}, errores: {})",
                        bundle_path.display(),
                        imported.verified_checksums,
                        imported.checksum_errors.len()
                    );
                    if let Some(last) = imported.snapshots.last() {
                        print_diag_snapshot(last);
                    }
                }
                return Ok(ExitCode::SUCCESS);
            }

            let ep = endpoint.or(default_endpoint);
            let prof = profile.or(default_profile);
            let target = resolve_remote_target(&cfg, ep.as_deref(), prof.as_deref())?;
            let use_collect = collect || !latest;
            let res = call_remote_rpc(
                &target,
                "diag",
                serde_json::json!({"profile": prof, "latest": latest, "collect": use_collect}),
            )
            .await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&res)?);
            } else if let Ok(snap) = serde_json::from_value::<crate::diag::DiagSnapshot>(res.clone()) {
                print_diag_snapshot(&snap);
            } else {
                print_remote_value(&res, true)?;
            }
            Ok(ExitCode::SUCCESS)
        }
        RemoteCommands::ProbeTarget {
            endpoint,
            profile,
            json,
        } => {
            let ep = endpoint.or(default_endpoint);
            let prof = profile.or(default_profile);
            let target = resolve_remote_target(&cfg, ep.as_deref(), prof.as_deref())?;
            let res = call_remote_rpc(
                &target,
                "probe_target",
                serde_json::json!({"profile": prof}),
            )
            .await?;
            print_remote_value(&res, json)?;
            Ok(ExitCode::SUCCESS)
        }
        RemoteCommands::Network { endpoint, json } => {
            let ep = endpoint.or(default_endpoint);
            let target = resolve_remote_target(&cfg, ep.as_deref(), default_profile.as_deref())?;
            let res = call_remote_rpc(&target, "network", serde_json::json!({})).await?;
            print_remote_value(&res, json)?;
            Ok(ExitCode::SUCCESS)
        }
        RemoteCommands::ReloadConfig {
            endpoint,
            yes,
            json,
        } => {
            if !yes {
                confirm_interactive(
                    "¿Recargar tether.toml y reiniciar workers en el endpoint remoto?",
                )?;
            }
            let ep = endpoint.or(default_endpoint);
            let target = resolve_remote_target(&cfg, ep.as_deref(), default_profile.as_deref())?;
            let res = call_remote_rpc(
                &target,
                "reload_config",
                serde_json::json!({"confirmed": true}),
            )
            .await?;
            print_remote_value(&res, json)?;
            Ok(ExitCode::SUCCESS)
        }
        RemoteCommands::SetLocalBind {
            endpoint,
            profile,
            bind,
            health_url,
            yes,
            json,
        } => {
            if !yes {
                confirm_interactive(&format!(
                    "¿Cambiar local_bind remoto a '{bind}' y reiniciar el perfil?"
                ))?;
            }
            let ep = endpoint.or(default_endpoint);
            let prof = profile.or(default_profile);
            let target = resolve_remote_target(&cfg, ep.as_deref(), prof.as_deref())?;
            let res = call_remote_rpc(
                &target,
                "set_local_bind",
                serde_json::json!({
                    "profile": prof,
                    "bind": bind,
                    "health_url": health_url,
                    "confirmed": true
                }),
            )
            .await?;
            print_remote_value(&res, json)?;
            Ok(ExitCode::SUCCESS)
        }
        RemoteCommands::SetProfileOption {
            endpoint,
            profile,
            key,
            value,
            yes,
            json,
        } => {
            if !yes {
                confirm_interactive(&format!(
                    "¿Modificar '{key}' = '{value}' en el endpoint remoto?"
                ))?;
            }
            let ep = endpoint.or(default_endpoint);
            let prof = profile.or(default_profile);
            let target = resolve_remote_target(&cfg, ep.as_deref(), prof.as_deref())?;
            let res = call_remote_rpc(
                &target,
                "set_profile_option",
                serde_json::json!({
                    "profile": prof,
                    "key": key,
                    "value": value,
                    "confirmed": true
                }),
            )
            .await?;
            print_remote_value(&res, json)?;
            Ok(ExitCode::SUCCESS)
        }
        RemoteCommands::RestartProfile {
            endpoint,
            profile,
            yes,
            json,
        } => {
            if !yes {
                confirm_interactive("¿Reiniciar el perfil remoto?")?;
            }
            let ep = endpoint.or(default_endpoint);
            let prof = profile.or(default_profile);
            let target = resolve_remote_target(&cfg, ep.as_deref(), prof.as_deref())?;
            let res = call_remote_rpc(
                &target,
                "restart_profile",
                serde_json::json!({"profile": prof, "confirmed": true}),
            )
            .await?;
            print_remote_value(&res, json)?;
            Ok(ExitCode::SUCCESS)
        }
        RemoteCommands::RestartAgent {
            endpoint,
            yes,
            json,
        } => {
            if !yes {
                confirm_interactive("¿Reconectar el agente remoto?")?;
            }
            let ep = endpoint.or(default_endpoint);
            let target = resolve_remote_target(&cfg, ep.as_deref(), default_profile.as_deref())?;
            let res = call_remote_rpc(
                &target,
                "restart_agent",
                serde_json::json!({"confirmed": true}),
            )
            .await?;
            print_remote_value(&res, json)?;
            Ok(ExitCode::SUCCESS)
        }
        RemoteCommands::InstallService {
            endpoint,
            profile,
            agent,
            system,
            force,
            yes,
            json,
        } => {
            if !yes {
                confirm_interactive("¿Instalar servicio persistente en el endpoint remoto?")?;
            }
            let ep = endpoint.or(default_endpoint);
            let prof = profile.or(default_profile);
            let target = resolve_remote_target(&cfg, ep.as_deref(), prof.as_deref())?;
            let res = call_remote_rpc(
                &target,
                "install_service",
                serde_json::json!({
                    "profile": prof,
                    "agent": agent,
                    "system": system,
                    "force": force,
                    "confirmed": true
                }),
            )
            .await?;
            print_remote_value(&res, json)?;
            Ok(ExitCode::SUCCESS)
        }
        RemoteCommands::UninstallService {
            endpoint,
            profile,
            agent,
            system,
            yes,
            json,
        } => {
            if !yes {
                confirm_interactive(
                    "DOBLE CONFIRMACIÓN: ¿Desinstalar el servicio persistente en el endpoint remoto?",
                )?;
            }
            let ep = endpoint.or(default_endpoint);
            let prof = profile.or(default_profile);
            let target = resolve_remote_target(&cfg, ep.as_deref(), prof.as_deref())?;
            let res = call_remote_rpc(
                &target,
                "uninstall_service",
                serde_json::json!({
                    "profile": prof,
                    "agent": agent,
                    "system": system,
                    "confirmed": true
                }),
            )
            .await?;
            print_remote_value(&res, json)?;
            Ok(ExitCode::SUCCESS)
        }
        RemoteCommands::ForgetHostKey {
            endpoint,
            host,
            yes,
            json,
        } => {
            if !yes {
                confirm_interactive(&format!(
                    "¿Eliminar la clave de '{host}' de known_hosts en el endpoint remoto?"
                ))?;
            }
            let ep = endpoint.or(default_endpoint);
            let target = resolve_remote_target(&cfg, ep.as_deref(), default_profile.as_deref())?;
            let res = call_remote_rpc(
                &target,
                "forget_host_key",
                serde_json::json!({"host": host, "confirmed": true}),
            )
            .await?;
            print_remote_value(&res, json)?;
            Ok(ExitCode::SUCCESS)
        }
        RemoteCommands::Update {
            endpoint,
            check,
            version,
            force,
            no_restart,
            yes,
            json,
        } => {
            if !check && !yes {
                if json {
                    bail!("En modo `--json` sin `--check` debes pasar `--yes` para confirmar.");
                }
                confirm_interactive(
                    "¿Actualizar el binario tetherctl en el endpoint remoto desde GitHub Releases (verificando SHA-256)?",
                )?;
            }
            let ep = endpoint.or(default_endpoint);
            let target = resolve_remote_target(&cfg, ep.as_deref(), default_profile.as_deref())?;
            let res = call_remote_rpc(
                &target,
                "self_update",
                serde_json::json!({
                    "check": check,
                    "version": version,
                    "force": force,
                    "no_restart": no_restart,
                    "confirmed": true
                }),
            )
            .await?;
            print_remote_value(&res, json)?;
            if !json && res.get("restart_scheduled").and_then(|v| v.as_bool()) == Some(true) {
                println!(
                    "Nota: el agente remoto se reiniciará en ~1s para recargar la nueva versión vía systemd/Task Scheduler."
                );
            }
            Ok(ExitCode::SUCCESS)
        }
    }
}

async fn handle_diag_command(config_path: &Path, action: DiagCommands) -> Result<ExitCode> {
    match action {
        DiagCommands::Collect {
            profile,
            reason,
            out,
            json,
        } => {
            let cfg = Config::load(config_path)?;
            let (name, _) = cfg.get_profile(profile.as_deref())?;
            let snap = collect_diag_snapshot(config_path, &cfg, name, &reason, out.as_deref()).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&snap)?);
            } else {
                print_diag_snapshot(&snap);
            }
            Ok(ExitCode::SUCCESS)
        }
        DiagCommands::Show {
            profile,
            latest: _,
            json,
        } => {
            let snap = load_latest_snapshot(profile.as_deref())?;
            if json {
                println!("{}", serde_json::to_string_pretty(&snap)?);
            } else {
                print_diag_snapshot(&snap);
            }
            Ok(ExitCode::SUCCESS)
        }
        DiagCommands::Export { profile, out, json } => {
            let summary = export_diag_bundle(profile.as_deref(), &out)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&summary)?);
            } else {
                println!(
                    "Paquete diagnóstico exportado ({}, {} archivos, {} bytes)\nRuta: {}\nSHA-256: {}",
                    summary.format,
                    summary.files_included,
                    summary.total_bytes,
                    summary.out_path,
                    summary.sha256
                );
            }
            Ok(ExitCode::SUCCESS)
        }
        DiagCommands::Import { in_path, json } => {
            let summary = import_diag_bundle(&in_path)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&summary)?);
            } else {
                println!(
                    "Paquete importado: {} | Checksums OK: {} | Errores: {} | Snapshots: {}",
                    summary.in_path,
                    summary.verified_checksums,
                    summary.checksum_errors.len(),
                    summary.snapshots.len()
                );
                if !summary.checksum_errors.is_empty() {
                    for err in &summary.checksum_errors {
                        println!("  [ERR] {err}");
                    }
                }
                if let Some(last) = summary.snapshots.last() {
                    print_diag_snapshot(last);
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        DiagCommands::Clear { profile, all, yes } => {
            if !all && profile.is_none() {
                bail!("Debes especificar --profile <nombre> o --all.");
            }
            if !yes {
                confirm_interactive("¿Eliminar snapshots diagnósticos locales en state/diag/?")?;
            }
            let removed = clear_diag_snapshots(profile.as_deref(), all)?;
            println!("Snapshots eliminados: {}", removed.len());
            Ok(ExitCode::SUCCESS)
        }
    }
}

fn print_doctor_report(rep: &crate::supervisor::DoctorReport) {
    println!("Diagnóstico preflight para '{}':", rep.profile);
    for chk in &rep.checks {
        let tag = match chk.status {
            CheckStatus::Pass => "PASS",
            CheckStatus::Warn => "WARN",
            CheckStatus::Fail => "FAIL",
        };
        println!("  [{tag}] {:14} {}", chk.name, chk.detail);
    }
    if !rep.suggested_actions.is_empty() {
        println!("Acciones sugeridas:");
        for act in &rep.suggested_actions {
            println!("  - {act}");
        }
    }
    println!(
        "Resultado general: {}",
        if rep.ok { "OK" } else { "CON ERRORES" }
    );
}

fn print_diag_snapshot(snap: &crate::diag::DiagSnapshot) {
    println!(
        "Snapshot '{}' ({} | {} | reason={})",
        snap.profile, snap.timestamp, snap.host.hostname, snap.reason
    );
    println!(
        "SO: {} ({}) | v{}",
        snap.host.os, snap.host.kernel, snap.tetherctl_version
    );
    for chk in &snap.checks {
        let tag = match chk.status {
            CheckStatus::Pass => "PASS",
            CheckStatus::Warn => "WARN",
            CheckStatus::Fail => "FAIL",
        };
        println!("  [{tag}] {:16} {}", chk.name, chk.detail);
    }
    if !snap.suggested_actions.is_empty() {
        println!("Acciones sugeridas:");
        for act in &snap.suggested_actions {
            println!("  - {act}");
        }
    }
    println!("SHA-256 snapshot: {}", snap.snapshot_sha256);
}

fn print_remote_value(val: &serde_json::Value, _json: bool) -> Result<()> {
    println!("{}", serde_json::to_string_pretty(val)?);
    Ok(())
}

async fn handle_cloud_command(
    config_path: &std::path::Path,
    action: CloudCommands,
) -> Result<ExitCode> {
    match action {
        CloudCommands::Create { profile, ttl } => {
            let cfg = Config::load(config_path)?;
            let cloud_cfg = cfg.require_cloud()?;
            let (name, prof) = cfg.get_profile(profile.as_deref())?;
            let provider = build_vultr_provider(cloud_cfg)?;
            let ctrl_ports = cfg_control_ports_for_profile(&cfg, prof);
            let state = cloud_create_with_provider(
                &provider,
                cloud_cfg,
                name,
                prof,
                ttl,
                &ctrl_ports,
                None,
            )
            .await?;
            println!("Instancia creada: {} ({})", state.instance_id, state.ip);
            println!(
                "Región: {} | Plan: {} | Puerto activo: {} | Modo: {}",
                state.region,
                state.plan,
                state.tunnel_port,
                prof.lifecycle_mode_label()
            );
            println!("{BILLING_WARNING}");
            Ok(ExitCode::SUCCESS)
        }

        CloudCommands::Destroy {
            profile,
            yes,
            force,
        } => {
            let cfg = Config::load(config_path)?;
            let cloud_cfg = cfg.require_cloud()?;
            let (name, _) = cfg.get_profile(profile.as_deref())?;
            if !yes {
                confirm_interactive(&format!(
                    "¿Destruir la instancia cloud del perfil '{name}' y detener su cobro?"
                ))?;
            }
            let provider = build_vultr_provider(cloud_cfg)?;
            cloud_destroy_with_provider(&provider, name, force, None).await?;
            println!("Instancia cloud de '{name}' destruida.");
            Ok(ExitCode::SUCCESS)
        }

        CloudCommands::Recreate { profile, yes } => {
            let cfg = Config::load(config_path)?;
            let cloud_cfg = cfg.require_cloud()?;
            let (name, prof) = cfg.get_profile(profile.as_deref())?;
            if !yes {
                confirm_interactive(&format!(
                    "¿Destruir y volver a crear la instancia cloud de '{name}'?"
                ))?;
            }
            let provider = build_vultr_provider(cloud_cfg)?;
            let ctrl_ports = cfg_control_ports_for_profile(&cfg, prof);
            let state = cloud_recreate_with_provider(
                &provider,
                cloud_cfg,
                name,
                prof,
                &ctrl_ports,
                None,
            )
            .await?;
            println!("Nueva instancia lista: {} | Nueva IP: {}", state.instance_id, state.ip);
            println!("{BILLING_WARNING}");
            Ok(ExitCode::SUCCESS)
        }

        CloudCommands::Status { profile, json } => {
            let cfg = Config::load(config_path)?;
            if let Some(ref p) = profile {
                let _ = cfg.get_profile(Some(p))?;
            }
            print_cloud_status(&cfg, profile.as_deref(), json)?;
            Ok(ExitCode::SUCCESS)
        }

        CloudCommands::Adopt {
            profile,
            instance_id,
        } => {
            let cfg = Config::load(config_path)?;
            let cloud_cfg = cfg.require_cloud()?;
            let (name, prof) = cfg.get_profile(profile.as_deref())?;
            let provider = build_vultr_provider(cloud_cfg)?;
            let st = cloud_adopt_with_provider(&provider, cloud_cfg, name, prof, &instance_id)
                .await?;
            println!(
                "Instancia {} adoptada para '{}' (IP: {}, región: {}, plan: {}).",
                st.instance_id, name, st.ip, st.region, st.plan
            );
            Ok(ExitCode::SUCCESS)
        }

        CloudCommands::List { profile, json } => {
            let cfg = Config::load(config_path)?;
            let cloud_cfg = cfg.require_cloud()?;
            let prefix = if let Some(p) = profile.as_deref() {
                let (_, prof) = cfg.get_profile(Some(p))?;
                Some(prof.label_prefix.clone())
            } else {
                None
            };
            let provider = build_vultr_provider(cloud_cfg)?;
            let instances = provider.list_instances(prefix.as_deref()).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&instances)?);
            } else if instances.is_empty() {
                println!("No se encontraron instancias cloud con ese prefijo.");
            } else {
                let mut table = Table::new();
                table.load_style(UTF8_FULL_CONDENSED);
                table.set_header(["ID", "LABEL", "IP", "REGION", "PLAN", "STATUS", "CREATED"]);
                for inst in instances {
                    table.add_row([
                        Cell::new(inst.id),
                        Cell::new(inst.label),
                        Cell::new(inst.main_ip),
                        Cell::new(inst.region),
                        Cell::new(inst.plan),
                        Cell::new(inst.status),
                        Cell::new(inst.date_created.unwrap_or_else(|| "-".to_string())),
                    ]);
                }
                println!("{table}");
            }
            Ok(ExitCode::SUCCESS)
        }

        CloudCommands::Reap { prefix, yes, json } => {
            let cfg = Config::load(config_path)?;
            let cloud_cfg = cfg.require_cloud()?;
            let provider = build_vultr_provider(cloud_cfg)?;
            let store = CloudStateStore::default_store();
            let eff_prefix = prefix.as_deref().unwrap_or("tether");
            let reaped =
                cloud_reap_with_provider(&provider, &store, Some(eff_prefix), !yes).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&reaped)?);
            } else if reaped.is_empty() {
                println!(
                    "No se encontraron instancias huérfanas con prefijo '{eff_prefix}'."
                );
            } else if !yes {
                println!(
                    "Vista previa (agrega --yes para destruir {} instancia(s) huérfana(s)):",
                    reaped.len()
                );
                for r in &reaped {
                    println!("  - {} | {} | {}", r.id, r.label, r.main_ip);
                }
            } else {
                println!("Instancias huérfanas destruidas: {}", reaped.len());
                for r in &reaped {
                    println!("  - {} ({})", r.id, r.label);
                }
            }
            Ok(ExitCode::SUCCESS)
        }

        CloudCommands::Watchdog { profile } => {
            let cfg = Config::load(config_path)?;
            let (name, prof) = cfg.get_profile(profile.as_deref())?;
            run_cloud_watchdog(&cfg, name, prof).await?;
            Ok(ExitCode::SUCCESS)
        }

        CloudCommands::UpdateDns { profile } => {
            let cfg = Config::load(config_path)?;
            let cloud_cfg = cfg.require_cloud()?;
            let (name, prof) = cfg.get_profile(profile.as_deref())?;
            let msg = cloud_update_dns(cloud_cfg, name, prof).await?;
            println!("{msg}");
            Ok(ExitCode::SUCCESS)
        }
    }
}

async fn handle_session_command(
    config_path: &std::path::Path,
    action: SessionCommands,
) -> Result<ExitCode> {
    match action {
        SessionCommands::Start {
            profile,
            fresh,
            ttl,
            json,
        } => {
            let cfg = Config::load(config_path)?;
            let (name, _) = cfg.get_profile(profile.as_deref())?;
            let summary = session_start(config_path, &cfg, name, fresh, ttl).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&summary)?);
            } else {
                println!("Sesión iniciada para '{}'", summary.profile);
                println!("Supervisor PID: {}", summary.supervisor_pid);
                if let Some(c) = &summary.cloud_instance {
                    let now = Utc::now();
                    println!(
                        "Instancia Cloud: {} | IP: {} | TTL: {} | Costo est.: ${:.4} USD",
                        c.instance_id,
                        c.ip,
                        c.format_ttl_remaining(now),
                        c.estimated_cost_usd(now)
                    );
                }
                if let Some(code) = summary.health.http_status {
                    println!("Health Check: {} ({} ms)", code, summary.health.latency_ms);
                } else {
                    println!(
                        "Health Check: ERROR ({})",
                        summary
                            .health
                            .error
                            .as_deref()
                            .unwrap_or("sin respuesta")
                    );
                }
                if let Some(warn) = &summary.billing_warning {
                    println!("{warn}");
                }
            }
            Ok(ExitCode::SUCCESS)
        }

        SessionCommands::Stop { profile, destroy } => {
            let cfg = Config::load(config_path)?;
            let (name, _) = cfg.get_profile(profile.as_deref())?;
            let (stopped_tunnel, destroyed_cloud) = session_stop(&cfg, name, destroy).await?;
            println!(
                "Sesión '{}': túnel detenido={}, instancia destruida={}.",
                name, stopped_tunnel, destroyed_cloud
            );
            if !destroyed_cloud && CloudStateStore::default_store().load_state(name).is_some() {
                println!("{BILLING_WARNING}");
            }
            Ok(ExitCode::SUCCESS)
        }
    }
}

fn confirm_interactive(prompt: &str) -> Result<()> {
    print!("{prompt} [s/N]: ");
    std::io::stdout().flush()?;
    let mut input = String::new();
    std::io::stdin().read_line(&mut input)?;
    let trimmed = input.trim().to_ascii_lowercase();
    if matches!(trimmed.as_str(), "s" | "si" | "sí" | "y" | "yes") {
        Ok(())
    } else {
        bail!("Operación cancelada por el usuario (usa --yes para confirmar sin prompt)");
    }
}

fn prompt_with_default(label: &str, default: &str) -> Result<String> {
    if default.is_empty() {
        print!("{label}: ");
    } else {
        print!("{label} [{default}]: ");
    }
    std::io::stdout().flush()?;
    let mut line = String::new();
    std::io::stdin().read_line(&mut line)?;
    let trimmed = line.trim();
    if trimmed.is_empty() {
        Ok(default.to_string())
    } else {
        Ok(trimmed.to_string())
    }
}

fn run_init_wizard(out: &Path) -> Result<()> {
    println!("Asistente interactivo de configuración tetherctl -> {}", out.display());
    if out.exists() {
        confirm_interactive(&format!(
            "El archivo {} ya existe. ¿Sobrescribir?",
            out.display()
        ))?;
    }

    let profile_name = prompt_with_default("Nombre del perfil", "lab-http")?;
    let mode_raw = prompt_with_default("Modo (local/reverse)", "local")?;
    let mode = match mode_raw.trim().to_ascii_lowercase().as_str() {
        "local" => TunnelMode::Local,
        "reverse" => TunnelMode::Reverse,
        other => bail!("Modo inválido '{other}': usa 'local' o 'reverse'"),
    };
    let ssh_host = prompt_with_default("Host o IP SSH (o 'auto' para cloud)", "203.0.113.10")?;
    let ssh_port: u16 = prompt_with_default("Puerto SSH", "22")?
        .parse()
        .map_err(|_| anyhow::anyhow!("ssh_port debe ser un entero positivo"))?;
    let ssh_user = prompt_with_default("Usuario SSH", "audit")?;
    let identity_file = prompt_with_default("Llave SSH privada", "~/.ssh/id_ed25519")?;
    let local_bind = prompt_with_default("Bind local (host:puerto)", "127.0.0.1:8080")?;
    let remote_bind = prompt_with_default("Bind remoto (host:puerto)", "127.0.0.1:9000")?;
    let health_url = prompt_with_default("URL de health check", "http://127.0.0.1:8080/")?;
    let cloud_ttl_hours: u64 = prompt_with_default("TTL cloud en horas (0 = persistente)", "0")?
        .parse()
        .map_err(|_| anyhow::anyhow!("cloud_ttl_hours debe ser un entero >= 0"))?;

    let mut cfg = Config::default();
    cfg.profiles.insert(
        profile_name.clone(),
        ProfileConfig {
            mode,
            ssh_host,
            ssh_port,
            tunnel_port: None,
            tunnel_ports: Vec::new(),
            ssh_user,
            identity_file: if identity_file.trim().is_empty() {
                None
            } else {
                Some(identity_file)
            },
            local_bind,
            remote_bind,
            health_url: if health_url.trim().is_empty() {
                None
            } else {
                Some(health_url)
            },
            check_interval_secs: 20,
            max_failures: 3,
            keepalive_jitter_secs: 0,
            proxy_command: None,
            backend: SshBackend::Russh,
            known_hosts_file: None,
            cloud_ttl_hours,
            auto_destroy_on_stop: false,
            max_cost_usd: None,
            label_prefix: "tether".to_string(),
            cloud_region: None,
            cloud_plan: None,
            cloud_os: None,
            remote_agent: None,
            duckdns_domain: None,
        },
    );
    cfg.validate()?;
    cfg.save(out)?;
    println!(
        "Configuración '{}' validada y guardada en {}",
        profile_name,
        out.display()
    );
    Ok(())
}

#[derive(Debug, Clone, serde::Serialize)]
struct StatusJsonEntry {
    profile: String,
    state: TunnelState,
    control_channel_connected: bool,
    http_status: Option<u16>,
    tunnel_pid: Option<u32>,
    recent_errors: Vec<SanitizedError>,
    restart_count: u64,
    mode: TunnelMode,
    local_bind: String,
    remote_bind: String,
    ssh_host: String,
    ssh_port: u16,
    active_tunnel_port: Option<u16>,
    remote_endpoint_name: Option<String>,
    supervisor_pid: Option<u32>,
    started_at: Option<chrono::DateTime<Utc>>,
    session_ended_at: Option<chrono::DateTime<Utc>>,
    updated_at: chrono::DateTime<Utc>,
    consecutive_failures: u32,
    last_health: Option<HealthResult>,
    latency_history: Vec<u64>,
}

fn build_status_json_entry(
    runtime: ProfileRuntimeState,
    agent_state: Option<&crate::agent::AgentRuntimeState>,
) -> StatusJsonEntry {
    let control_channel_connected = effective_control_channel_connected(&runtime, agent_state);
    let http_status = runtime.last_health.as_ref().and_then(|h| h.http_status);
    StatusJsonEntry {
        profile: runtime.profile,
        state: runtime.state,
        control_channel_connected,
        http_status,
        tunnel_pid: runtime.tunnel_pid,
        recent_errors: runtime.recent_errors,
        restart_count: runtime.restart_count,
        mode: runtime.mode,
        local_bind: runtime.local_bind,
        remote_bind: runtime.remote_bind,
        ssh_host: runtime.ssh_host,
        ssh_port: runtime.ssh_port,
        active_tunnel_port: runtime.active_tunnel_port,
        remote_endpoint_name: runtime.remote_endpoint_name,
        supervisor_pid: runtime.supervisor_pid,
        started_at: runtime.started_at,
        session_ended_at: runtime.session_ended_at,
        updated_at: runtime.updated_at,
        consecutive_failures: runtime.consecutive_failures,
        last_health: runtime.last_health,
        latency_history: runtime.latency_history,
    }
}

fn print_status_json(cfg: &Config, filter_profile: Option<&str>) -> Result<()> {
    let store = StateStore::default_store();
    let agent_state = crate::agent::AgentStateStore::default_store().load_state();
    let list: Vec<StatusJsonEntry> = cfg
        .profiles
        .iter()
        .filter(|(name, _)| filter_profile.is_none_or(|f| f == name.as_str()))
        .map(|(name, profile)| {
            build_status_json_entry(
                load_or_default_state(&store, name, profile),
                agent_state.as_ref(),
            )
        })
        .collect();
    println!("{}", serde_json::to_string_pretty(&list)?);
    Ok(())
}

fn print_status_table(cfg: &Config, filter_profile: Option<&str>) {
    let store = StateStore::default_store();
    let now = Utc::now();

    let mut table = Table::new();
    table.load_style(UTF8_FULL_CONDENSED);
    table.set_content_arrangement(ContentArrangement::Dynamic);
    table.set_header([
        "PROFILE",
        "MODE",
        "LOCAL_BIND",
        "REMOTE_BIND",
        "PID",
        "UPTIME",
        "STATE",
        "LAST_HEALTH",
        "HTTP_STATUS",
    ]);

    for (name, profile) in &cfg.profiles {
        if let Some(filter) = filter_profile
            && filter != name
        {
            continue;
        }
        let st = load_or_default_state(&store, name, profile);
        let pid = st
            .tunnel_pid
            .or(st.supervisor_pid)
            .map(|p| p.to_string())
            .unwrap_or_else(|| "-".to_string());
        let uptime = match st.state {
            TunnelState::Stopped => "-".to_string(),
            _ => st
                .uptime_secs(now)
                .map(format_duration)
                .unwrap_or_else(|| "-".to_string()),
        };
        let (last_health, http_status) = match &st.last_health {
            Some(h) => {
                let ts = h.checked_at.format("%Y-%m-%d %H:%M:%S UTC").to_string();
                let status = match h.http_status {
                    Some(code) => format!("{code} ({}ms)", h.latency_ms),
                    None => "ERROR".to_string(),
                };
                (ts, status)
            }
            None => ("-".to_string(), "-".to_string()),
        };

        table.add_row([
            Cell::new(name),
            Cell::new(profile.mode.to_string()),
            Cell::new(&profile.local_bind),
            Cell::new(&profile.remote_bind),
            Cell::new(pid),
            Cell::new(uptime),
            Cell::new(st.state.to_string()),
            Cell::new(last_health),
            Cell::new(http_status),
        ]);
    }

    println!("{table}");
}

fn print_cloud_status(cfg: &Config, filter_profile: Option<&str>, json: bool) -> Result<()> {
    let cloud_store = CloudStateStore::default_store();
    let now = Utc::now();

    let rows: Vec<_> = cfg
        .profiles
        .iter()
        .filter(|(name, _)| filter_profile.is_none_or(|f| f == name.as_str()))
        .filter_map(|(name, _)| cloud_store.load_state(name))
        .collect();

    if json {
        #[derive(serde::Serialize)]
        struct CloudStatusJson {
            profile: String,
            instance_id: String,
            ip: String,
            region: String,
            plan: String,
            created_at: String,
            uptime: String,
            hourly_rate_usd: f64,
            estimated_cost_usd: f64,
            max_cost_usd: Option<f64>,
            ttl_remaining: String,
            tags: Vec<String>,
            status: String,
        }
        let out: Vec<CloudStatusJson> = rows
            .iter()
            .map(|c| CloudStatusJson {
                profile: c.profile.clone(),
                instance_id: c.instance_id.clone(),
                ip: c.ip.clone(),
                region: c.region.clone(),
                plan: c.plan.clone(),
                created_at: c.created_at.to_rfc3339(),
                uptime: format_duration(c.uptime_secs(now)),
                hourly_rate_usd: c.hourly_rate_usd,
                estimated_cost_usd: (c.estimated_cost_usd(now) * 10000.0).round() / 10000.0,
                max_cost_usd: c.max_cost_usd,
                ttl_remaining: c.format_ttl_remaining(now),
                tags: c.tags.clone(),
                status: c.status.clone(),
            })
            .collect();
        println!("{}", serde_json::to_string_pretty(&out)?);
        return Ok(());
    }

    if rows.is_empty() {
        println!("No hay instancias cloud registradas localmente.");
        return Ok(());
    }

    let mut table = Table::new();
    table.load_style(UTF8_FULL_CONDENSED);
    table.set_header([
        "PROFILE",
        "INSTANCE_ID",
        "IP",
        "REGION",
        "PLAN",
        "CREATED_AT",
        "UPTIME",
        "USD/H",
        "EST_COST",
        "TTL_REM",
        "TAGS",
        "STATE",
    ]);

    for c in &rows {
        let tags_str = if c.tags.is_empty() {
            "-".to_string()
        } else {
            c.tags.join(",")
        };
        table.add_row([
            Cell::new(&c.profile),
            Cell::new(&c.instance_id),
            Cell::new(&c.ip),
            Cell::new(&c.region),
            Cell::new(&c.plan),
            Cell::new(c.created_at.format("%Y-%m-%d %H:%M UTC").to_string()),
            Cell::new(format_duration(c.uptime_secs(now))),
            Cell::new(format!("${:.4}", c.hourly_rate_usd)),
            Cell::new(format!("${:.4}", c.estimated_cost_usd(now))),
            Cell::new(c.format_ttl_remaining(now)),
            Cell::new(tags_str),
            Cell::new(&c.status),
        ]);
    }
    println!("{table}");
    println!("{BILLING_WARNING}");
    Ok(())
}

fn print_health_summary(profile: &str, res: &crate::health::HealthResult) {
    println!("Perfil:   {profile}");
    println!("URL:      {}", res.url);
    println!("Latencia: {} ms", res.latency_ms);
    if res.reachable {
        let code = res
            .http_status
            .map(|c| c.to_string())
            .unwrap_or_else(|| "-".to_string());
        let text = res.status_text.as_deref().unwrap_or("");
        println!("HTTP:     {} {}", code, text);
        if res.headers.is_empty() {
            println!("Headers:  (ninguno de los permitidos)");
        } else {
            println!("Headers:");
            for (k, v) in &res.headers {
                println!("  {k}: {v}");
            }
        }
    } else {
        println!("HTTP:     ERROR");
        if let Some(err) = &res.error {
            println!("Detalle:  {err}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_json_falls_back_to_agent_control_channel_connected_and_orders_fields() {
        let runtime = ProfileRuntimeState {
            profile: "visionweb-rev".to_string(),
            mode: TunnelMode::Reverse,
            local_bind: "198.51.100.20:80".to_string(),
            remote_bind: "127.0.0.1:9000".to_string(),
            ssh_host: "203.0.113.10".to_string(),
            ssh_port: 8080,
            active_tunnel_port: Some(8080),
            control_channel_connected: false,
            remote_endpoint_name: None,
            state: TunnelState::Running,
            supervisor_pid: Some(100),
            tunnel_pid: Some(200),
            started_at: Some(Utc::now()),
            session_ended_at: None,
            updated_at: Utc::now(),
            restart_count: 0,
            consecutive_failures: 0,
            last_health: Some(HealthResult {
                checked_at: Utc::now(),
                url: "http://198.51.100.20/".to_string(),
                reachable: true,
                http_status: Some(200),
                status_text: Some("OK".to_string()),
                latency_ms: 42,
                headers: Default::default(),
                error: None,
            }),
            latency_history: vec![42],
            recent_errors: vec![],
        };
        let agent = crate::agent::AgentRuntimeState {
            name: "sede-a".to_string(),
            listen: "127.0.0.1:9010".to_string(),
            control_port: 9010,
            ssh_host: "203.0.113.10".to_string(),
            active_ssh_port: Some(8080),
            connected: true,
            pid: Some(99),
            last_error: None,
            updated_at: Utc::now(),
        };

        let entry = build_status_json_entry(runtime, Some(&agent));
        let json = serde_json::to_string_pretty(&entry).unwrap();
        assert!(entry.control_channel_connected);
        assert_eq!(entry.http_status, Some(200));

        // Verify priority ordering in serialized JSON.
        let i_state = json.find("\"state\"").unwrap();
        let i_ctrl = json.find("\"control_channel_connected\"").unwrap();
        let i_http = json.find("\"http_status\"").unwrap();
        let i_pid = json.find("\"tunnel_pid\"").unwrap();
        let i_errs = json.find("\"recent_errors\"").unwrap();
        let i_rest = json.find("\"restart_count\"").unwrap();
        let i_mode = json.find("\"mode\"").unwrap();
        assert!(i_state < i_ctrl && i_ctrl < i_http && i_http < i_pid && i_pid < i_errs && i_errs < i_rest && i_rest < i_mode);
    }
}
