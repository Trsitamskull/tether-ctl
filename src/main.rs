mod cli;
mod cloud;
mod config;
mod health;
mod report;
mod service;
mod ssh;
mod supervisor;
mod tui;

use std::io::Write as _;
use std::process::ExitCode;
use std::time::Duration;

use anyhow::{Result, bail};
use chrono::Utc;
use clap::Parser;
use comfy_table::{Cell, ContentArrangement, Table, presets::UTF8_FULL_CONDENSED};
use tracing_subscriber::EnvFilter;
use tracing_subscriber::fmt::writer::MakeWriterExt;

use crate::cli::{Cli, CloudCommands, Commands, SessionCommands};
use crate::cloud::{
    BILLING_WARNING, CloudStateStore, Provider, build_vultr_provider, cloud_adopt_with_provider,
    cloud_create_with_provider, cloud_destroy_with_provider, cloud_recreate_with_provider,
    cloud_update_dns, run_cloud_watchdog, session_start, session_stop,
};
use crate::config::{Config, SshBackend};
use crate::health::check_health;
use crate::report::{build_report, render_markdown, write_reports};
use crate::service::{install_service, uninstall_service};
use crate::supervisor::{
    RotatingLogWriter, StateStore, TunnelState, format_duration, load_or_default_state,
    resolve_effective_profile, run_supervisor, validate_profile_for_up,
};

#[tokio::main]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    let is_tui_mode = matches!(cli.command, None if !cli.no_tui)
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
        // In TUI mode, write logs strictly to the rotating log file so the alternate
        // screen is never corrupted by stderr output.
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
            let cfg = Config::load(&cli.config)?;
            if let Some(ref p) = profile {
                let _ = cfg.get_profile(Some(p))?;
            }
            tui::run_tui(cli.config, cfg, profile, refresh_secs).await?;
            Ok(ExitCode::SUCCESS)
        }

        Commands::Up { profile } => {
            let cfg = Config::load(&cli.config)?;
            let (name, prof) = cfg.get_profile(profile.as_deref())?;
            validate_profile_for_up(prof)?;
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

            let report = build_report(name, prof, &runtime, cloud_state.as_ref(), fresh_health);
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
            dry_run,
        } => {
            let cfg = Config::load(&cli.config)?;
            let (name, _) = cfg.get_profile(profile.as_deref())?;
            install_service(name, &cli.config, system, watchdog, dry_run)?;
            Ok(ExitCode::SUCCESS)
        }

        Commands::UninstallService {
            profile,
            system,
            watchdog,
        } => {
            let cfg = Config::load(&cli.config)?;
            let (name, _) = cfg.get_profile(profile.as_deref())?;
            uninstall_service(name, system, watchdog)?;
            Ok(ExitCode::SUCCESS)
        }

        Commands::Cloud { action } => handle_cloud_command(&cli.config, action).await,

        Commands::Session { action } => handle_session_command(&cli.config, action).await,

        Commands::Worker { profile } => {
            let cfg = Config::load(&cli.config)?;
            let (name, prof) = cfg.get_profile(Some(&profile))?;
            let resolved = resolve_effective_profile(name, prof)?;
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

async fn handle_cloud_command(_config_path: &std::path::Path, action: CloudCommands) -> Result<ExitCode> {
    match action {
        CloudCommands::Create { profile, ttl } => {
            let cfg = Config::load(_config_path)?;
            let cloud_cfg = cfg.require_cloud()?;
            let (name, prof) = cfg.get_profile(profile.as_deref())?;
            let provider = build_vultr_provider(cloud_cfg)?;
            let state =
                cloud_create_with_provider(&provider, cloud_cfg, name, prof, ttl, None).await?;
            println!("Instancia creada: {} ({})", state.instance_id, state.ip);
            println!("Región: {} | Plan: {} | Modo: {}", state.region, state.plan, prof.lifecycle_mode_label());
            println!("{BILLING_WARNING}");
            Ok(ExitCode::SUCCESS)
        }

        CloudCommands::Destroy {
            profile,
            yes,
            force,
        } => {
            let cfg = Config::load(_config_path)?;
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
            let cfg = Config::load(_config_path)?;
            let cloud_cfg = cfg.require_cloud()?;
            let (name, prof) = cfg.get_profile(profile.as_deref())?;
            if !yes {
                confirm_interactive(&format!(
                    "¿Destruir y volver a crear la instancia cloud de '{name}'?"
                ))?;
            }
            let provider = build_vultr_provider(cloud_cfg)?;
            let state =
                cloud_recreate_with_provider(&provider, cloud_cfg, name, prof, None).await?;
            println!("Nueva instancia lista: {} | Nueva IP: {}", state.instance_id, state.ip);
            println!("{BILLING_WARNING}");
            Ok(ExitCode::SUCCESS)
        }

        CloudCommands::Status { profile, json } => {
            let cfg = Config::load(_config_path)?;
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
            let cfg = Config::load(_config_path)?;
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
            let cfg = Config::load(_config_path)?;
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

        CloudCommands::Watchdog { profile } => {
            let cfg = Config::load(_config_path)?;
            let (name, prof) = cfg.get_profile(profile.as_deref())?;
            run_cloud_watchdog(&cfg, name, prof).await?;
            Ok(ExitCode::SUCCESS)
        }

        CloudCommands::UpdateDns { profile } => {
            let cfg = Config::load(_config_path)?;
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
            if !destroyed_cloud
                && CloudStateStore::default_store().load_state(name).is_some()
            {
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

fn print_status_json(cfg: &Config, filter_profile: Option<&str>) -> Result<()> {
    let store = StateStore::default_store();
    let list: Vec<_> = cfg
        .profiles
        .iter()
        .filter(|(name, _)| filter_profile.is_none_or(|f| f == name.as_str()))
        .map(|(name, profile)| load_or_default_state(&store, name, profile))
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
            ttl_remaining: String,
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
                ttl_remaining: c.format_ttl_remaining(now),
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
        "STATE",
    ]);

    for c in &rows {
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
