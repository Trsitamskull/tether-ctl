use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File};
use std::io::{Cursor, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use anyhow::{Context, Result};
use chrono::Utc;
use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::process::Command;

use crate::agent::{AgentRuntimeState, AgentStateStore};
use crate::config::{Config, DiagConfig, TunnelMode, parse_host_port};
use crate::health::{check_health, check_tcp_port, sanitize_text};
use crate::ssh::select_reachable_tunnel_port;
use crate::supervisor::{
    CheckStatus, DoctorCheck, ProfileRuntimeState, StateStore, default_state_dir,
    load_or_default_state, read_recent_log_lines, resolve_base_data_dir, run_doctor,
    sanitize_profile_filename, suggest_actions_from_checks,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostInfo {
    pub hostname: String,
    pub os: String,
    pub kernel: String,
    pub uptime_secs: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct NetworkSnapshot {
    pub links: Vec<String>,
    pub addrs: Vec<String>,
    pub routes: Vec<String>,
    pub ethtool: Vec<String>,
    pub resolv_conf: Vec<String>,
    pub nmcli: Vec<String>,
    pub dhcp_hints: Vec<String>,
    pub listeners: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ServiceSnapshot {
    pub agent_state: Option<AgentRuntimeState>,
    pub profile_state: Option<ProfileRuntimeState>,
    pub service_status: Vec<String>,
    pub journal_tail: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiagSnapshot {
    pub timestamp: String,
    pub profile: String,
    pub mode: TunnelMode,
    pub reason: String,
    pub tetherctl_version: String,
    pub config_sha256: Option<String>,
    pub host: HostInfo,
    pub checks: Vec<DoctorCheck>,
    pub network: NetworkSnapshot,
    pub services: ServiceSnapshot,
    pub logs_tail: Vec<String>,
    pub suggested_actions: Vec<String>,
    pub summary_sha256: String,
    pub snapshot_sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiagExportSummary {
    pub out_path: String,
    pub format: String,
    pub files_included: usize,
    pub total_bytes: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiagImportSummary {
    pub in_path: String,
    pub verified_checksums: usize,
    pub checksum_errors: Vec<String>,
    pub snapshots: Vec<DiagSnapshot>,
    pub readme_excerpt: Vec<String>,
}

pub fn diag_dir_default() -> PathBuf {
    default_state_dir().join("diag")
}

/// Collect a sanitized offline diagnostic snapshot for `profile_name`, persist it atomically
/// to `state/diag/<profile>-<UTC>.json` and `state/diag/<profile>-latest.json`, and rotate old files.
/// Never fails due to unreachable network, DNS, or VPS.
pub async fn collect_diag_snapshot(
    config_path: &Path,
    cfg: &Config,
    profile_name: &str,
    reason: &str,
    out_dir_override: Option<&Path>,
) -> Result<DiagSnapshot> {
    let diag_dir = out_dir_override
        .map(Path::to_path_buf)
        .unwrap_or_else(diag_dir_default);
    collect_diag_snapshot_in_dir(config_path, cfg, profile_name, reason, &diag_dir).await
}

pub async fn collect_diag_snapshot_in_dir(
    config_path: &Path,
    cfg: &Config,
    profile_name: &str,
    reason: &str,
    diag_dir: &Path,
) -> Result<DiagSnapshot> {
    let (_, profile) = cfg.get_profile(Some(profile_name))?;
    let doctor_rep = run_doctor(config_path, cfg, profile_name, false).await;
    let mut checks = doctor_rep.checks;

    let (host, network) = if cfg.diag.include_system_info {
        collect_host_and_network(&profile.local_bind).await
    } else {
        (collect_basic_host_info().await, NetworkSnapshot::default())
    };

    // Derive link & DHCP checks from network snapshot (offline-safe).
    checks.push(evaluate_link_check(&network));
    checks.push(evaluate_dhcp_check(&network));
    checks.push(evaluate_port_conflict_check(profile, &network));

    if let Some(agent_cfg) = &cfg.agent {
        let ag_st = AgentStateStore::default_store().load_state();
        let ctrl_ok = ag_st.as_ref().is_some_and(|s| s.connected);
        let ctrl_detail = match &ag_st {
            Some(s) if s.connected => format!(
                "Agente '{}' conectado a {}:{}",
                s.name, s.ssh_host, agent_cfg.control_port
            ),
            Some(s) => format!(
                "Canal de control desconectado ({})",
                s.last_error
                    .as_deref()
                    .map(sanitize_text)
                    .unwrap_or_else(|| "sin detalle".to_string())
            ),
            None => "Sin estado local state/agent.json".to_string(),
        };
        checks.push(DoctorCheck {
            name: "control_channel".to_string(),
            status: if ctrl_ok {
                CheckStatus::Pass
            } else {
                CheckStatus::Warn
            },
            detail: ctrl_detail,
        });
    }

    // Explicit target probe summary matching diag schema (`target_tcp` & `vps_ssh_port`).
    if let Err(err) = check_tcp_port(&profile.local_bind, Duration::from_secs(2)).await {
        checks.push(DoctorCheck {
            name: "target_tcp".to_string(),
            status: CheckStatus::Fail,
            detail: sanitize_text(&format!("TCP {}: {err}", profile.local_bind)),
        });
    } else {
        let mut detail = format!("TCP {} ok", profile.local_bind);
        if let Some(url) = &profile.health_url {
            let h = check_health(url, Duration::from_secs(4)).await;
            if let Some(code) = h.http_status {
                detail = format!("{detail}; HTTP {code} ({} ms)", h.latency_ms);
            }
        }
        checks.push(DoctorCheck {
            name: "target_tcp".to_string(),
            status: CheckStatus::Pass,
            detail,
        });
    }

    let ssh_ports = profile.effective_tunnel_ports();
    let vps_host = resolve_probe_host(profile_name, profile);
    if !vps_host.is_empty() {
        let (chosen, open) =
            select_reachable_tunnel_port(&vps_host, &ssh_ports, Duration::from_secs(2)).await;
        checks.push(DoctorCheck {
            name: "vps_ssh_port".to_string(),
            status: if open {
                CheckStatus::Pass
            } else {
                CheckStatus::Fail
            },
            detail: if open {
                format!("{vps_host}:{chosen} alcanzable por TCP")
            } else {
                format!("{vps_host}:{ssh_ports:?} sin respuesta TCP")
            },
        });
    }

    let suggested_actions = suggest_actions_from_checks(&checks, profile);
    let services = collect_service_snapshot(profile_name, profile, cfg.diag.include_system_info).await;
    let logs_tail = read_recent_log_lines(80)
        .into_iter()
        .map(|l| sanitize_text(&l))
        .collect();

    let config_sha256 = fs::read(config_path)
        .ok()
        .map(|bytes| sha256_hex(&bytes));

    let now = Utc::now();
    let mut snap = DiagSnapshot {
        timestamp: now.to_rfc3339(),
        profile: profile_name.to_string(),
        mode: profile.mode,
        reason: sanitize_text(reason),
        tetherctl_version: env!("CARGO_PKG_VERSION").to_string(),
        config_sha256,
        host,
        checks,
        network,
        services,
        logs_tail,
        suggested_actions,
        summary_sha256: String::new(),
        snapshot_sha256: String::new(),
    };

    enforce_snapshot_budget(&mut snap, &cfg.diag);
    finalize_snapshot_hashes(&mut snap)?;

    save_and_rotate_snapshot(diag_dir, profile_name, &snap, cfg.diag.max_snapshots)?;
    Ok(snap)
}

fn resolve_probe_host(profile_name: &str, profile: &crate::config::ProfileConfig) -> String {
    if !profile.ssh_host.trim().eq_ignore_ascii_case("auto") {
        return profile.ssh_host.clone();
    }
    crate::cloud::CloudStateStore::default_store()
        .load_state(profile_name)
        .map(|c| c.ip)
        .unwrap_or_default()
}

fn evaluate_link_check(net: &NetworkSnapshot) -> DoctorCheck {
    if net.links.is_empty() {
        return DoctorCheck {
            name: "link".to_string(),
            status: CheckStatus::Warn,
            detail: "Sin salida de interfaz local disponible".to_string(),
        };
    }
    let up_lines: Vec<&str> = net
        .links
        .iter()
        .map(String::as_str)
        .filter(|l| {
            let low = l.to_ascii_lowercase();
            !low.starts_with("lo ")
                && (low.contains(" up ")
                    || low.ends_with(" up")
                    || low.contains("state up")
                    || low.contains("connected"))
        })
        .collect();
    if up_lines.is_empty() {
        DoctorCheck {
            name: "link".to_string(),
            status: CheckStatus::Fail,
            detail: "Ninguna interfaz física UP detectada".to_string(),
        }
    } else {
        DoctorCheck {
            name: "link".to_string(),
            status: CheckStatus::Pass,
            detail: sanitize_text(up_lines[0]),
        }
    }
}

fn evaluate_dhcp_check(net: &NetworkSnapshot) -> DoctorCheck {
    let non_lo_ips: Vec<&str> = net
        .addrs
        .iter()
        .map(String::as_str)
        .filter(|l| !l.starts_with("lo ") && !l.contains("127.0.0.1"))
        .filter(|l| l.contains('/') || l.contains("IPv4") || l.contains("192.") || l.contains("172.") || l.contains("10."))
        .collect();
    if non_lo_ips.is_empty() {
        DoctorCheck {
            name: "dhcp".to_string(),
            status: CheckStatus::Fail,
            detail: "Sin IP asignada en interfaces no-loopback".to_string(),
        }
    } else {
        DoctorCheck {
            name: "dhcp".to_string(),
            status: CheckStatus::Pass,
            detail: sanitize_text(non_lo_ips[0]),
        }
    }
}

fn evaluate_port_conflict_check(
    profile: &crate::config::ProfileConfig,
    net: &NetworkSnapshot,
) -> DoctorCheck {
    if profile.mode == TunnelMode::Local
        && let Ok((_, port)) = parse_host_port(&profile.local_bind)
    {
        let needle = format!(":{port}");
        let conflict = net
            .listeners
            .iter()
            .find(|line| line.contains(&needle) && !line.contains("tetherctl"));
        if let Some(hit) = conflict {
            return DoctorCheck {
                name: "port_conflict".to_string(),
                status: CheckStatus::Warn,
                detail: format!("Puerto {} ocupado: {}", profile.local_bind, sanitize_text(hit)),
            };
        }
    }
    DoctorCheck {
        name: "port_conflict".to_string(),
        status: CheckStatus::Pass,
        detail: "Sin conflicto local detectado en sockets LISTEN".to_string(),
    }
}

pub async fn collect_host_and_network(local_bind: &str) -> (HostInfo, NetworkSnapshot) {
    let host = collect_basic_host_info().await;
    #[allow(unused_mut)]
    let mut net = NetworkSnapshot::default();

    #[cfg(target_os = "linux")]
    {
        net.links = run_cmd_lines("ip", &["-br", "link"], 40).await;
        net.addrs = run_cmd_lines("ip", &["-br", "addr"], 40).await;
        net.routes = run_cmd_lines("ip", &["route"], 40).await;
        net.nmcli = run_cmd_lines("nmcli", &["device", "status"], 20).await;
        net.listeners = run_cmd_lines("ss", &["-tlnp"], 50).await;
        net.resolv_conf = fs::read_to_string("/etc/resolv.conf")
            .unwrap_or_default()
            .lines()
            .filter(|l| !l.trim().is_empty() && !l.trim_start().starts_with('#'))
            .take(20)
            .map(sanitize_text)
            .collect();
        if net.resolv_conf.is_empty() {
            net.resolv_conf = run_cmd_lines("resolvectl", &["status"], 30).await;
        }
        // Best-effort ethtool on preferred UP interface (fallback to first physical NIC).
        let candidates: Vec<(&str, &str)> = net
            .links
            .iter()
            .filter_map(|l| {
                let mut parts = l.split_whitespace();
                let iface = parts.next()?;
                let state = parts.next().unwrap_or("UNKNOWN");
                if iface == "lo" || iface.starts_with("docker") || iface.starts_with("veth") {
                    None
                } else {
                    Some((iface, state))
                }
            })
            .collect();
        if let Some((iface, state)) = candidates
            .iter()
            .copied()
            .find(|(_, st)| st.eq_ignore_ascii_case("UP"))
            .or_else(|| candidates.first().copied())
        {
            let eth_lines: Vec<String> = run_cmd_lines("ethtool", &[iface], 25)
                .await
                .into_iter()
                .filter(|l| {
                    let low = l.to_ascii_lowercase();
                    low.contains("speed:")
                        || low.contains("duplex:")
                        || low.contains("link detected:")
                })
                .collect();
            if !eth_lines.is_empty() {
                net.ethtool
                    .push(format!("Interfaz consultada: {iface} ({state})"));
                net.ethtool.extend(eth_lines);
            }
        }
        // Best-effort DHCP/802.1X journal hints (never fails if unavailable).
        net.dhcp_hints = run_cmd_lines(
            "journalctl",
            &[
                "-n",
                "40",
                "--no-pager",
                "-g",
                "dhcp|802\\.1x|eapol|link",
            ],
            25,
        )
        .await;
        if let Ok((h, _)) = parse_host_port(local_bind)
            && h.parse::<std::net::IpAddr>().is_err()
        {
            let dns_out = run_cmd_lines("getent", &["hosts", &h], 5).await;
            if !dns_out.is_empty() {
                net.dhcp_hints.extend(dns_out);
            }
        }
    }

    #[cfg(target_os = "windows")]
    {
        net.links = run_cmd_lines(
            "powershell",
            &[
                "-NoProfile",
                "-Command",
                "Get-NetAdapter | Select-Object Name,Status,LinkSpeed | Format-Table -AutoSize",
            ],
            30,
        )
        .await;
        net.addrs = run_cmd_lines("ipconfig", &["/all"], 60).await;
        net.routes = run_cmd_lines(
            "powershell",
            &[
                "-NoProfile",
                "-Command",
                "Get-NetRoute -AddressFamily IPv4 | Select-Object DestinationPrefix,NextHop,InterfaceAlias,RouteMetric | Format-Table -AutoSize",
            ],
            30,
        )
        .await;
        net.resolv_conf = run_cmd_lines(
            "powershell",
            &[
                "-NoProfile",
                "-Command",
                "Get-DnsClientServerAddress -AddressFamily IPv4 | Format-Table -AutoSize",
            ],
            25,
        )
        .await;
        net.listeners = run_cmd_lines("netstat", &["-ano", "-p", "TCP"], 40).await;
        let _ = local_bind;
    }

    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    {
        let _ = local_bind;
    }

    (host, net)
}

async fn collect_basic_host_info() -> HostInfo {
    let hostname = run_cmd_lines("hostname", &[], 1)
        .await
        .into_iter()
        .next()
        .unwrap_or_else(|| "unknown".to_string());

    #[cfg(target_os = "linux")]
    {
        let kernel = run_cmd_lines("uname", &["-srm"], 1)
            .await
            .into_iter()
            .next()
            .unwrap_or_else(|| "Linux".to_string());
        let os = fs::read_to_string("/etc/os-release")
            .ok()
            .and_then(|txt| {
                txt.lines()
                    .find_map(|l| l.strip_prefix("PRETTY_NAME="))
                    .map(|v| sanitize_text(v.trim_matches('"')))
            })
            .unwrap_or_else(|| "Linux".to_string());
        let uptime_secs = fs::read_to_string("/proc/uptime")
            .ok()
            .and_then(|s| s.split_whitespace().next().and_then(|n| n.parse::<f64>().ok()))
            .map(|secs| secs.max(0.0) as u64);
        HostInfo {
            hostname,
            os,
            kernel,
            uptime_secs,
        }
    }

    #[cfg(not(target_os = "linux"))]
    {
        HostInfo {
            hostname,
            os: std::env::consts::OS.to_string(),
            kernel: std::env::consts::ARCH.to_string(),
            uptime_secs: None,
        }
    }
}

#[cfg(target_os = "linux")]
fn filter_journal_noise(lines: Vec<String>) -> Vec<String> {
    lines
        .into_iter()
        .filter(|l| {
            let trimmed = l.trim();
            !trimmed.is_empty()
                && !trimmed.starts_with("-- No entries --")
                && !trimmed.starts_with("-- Journal begins")
        })
        .collect()
}

async fn collect_service_snapshot(
    profile_name: &str,
    profile: &crate::config::ProfileConfig,
    include_system: bool,
) -> ServiceSnapshot {
    let tunnel_store = StateStore::default_store();
    let agent_state = AgentStateStore::default_store().load_state();
    let profile_state = Some(load_or_default_state(&tunnel_store, profile_name, profile));
    #[allow(unused_mut)]
    let mut service_status = Vec::new();
    #[allow(unused_mut)]
    let mut journal_tail = Vec::new();

    if include_system {
        #[cfg(target_os = "linux")]
        {
            let profile_slug = sanitize_profile_filename(profile_name);
            let profile_unit = format!("tetherctl-{profile_slug}.service");
            for unit in [profile_unit.as_str(), "tetherctl-agent.service"] {
                let sys_lines =
                    run_cmd_lines("systemctl", &["status", unit, "--no-pager"], 15).await;
                let sys_missing = sys_lines.is_empty()
                    || sys_lines
                        .iter()
                        .any(|l| l.to_ascii_lowercase().contains("could not be found"));
                if !sys_missing {
                    service_status.push(format!("[systemd --system] {unit}"));
                    service_status.extend(sys_lines);
                } else {
                    let usr_lines = run_cmd_lines(
                        "systemctl",
                        &["--user", "status", unit, "--no-pager"],
                        15,
                    )
                    .await;
                    let usr_missing = usr_lines.is_empty()
                        || usr_lines
                            .iter()
                            .any(|l| l.to_ascii_lowercase().contains("could not be found"));
                    if !usr_missing {
                        service_status.push(format!("[systemd --user] {unit}"));
                        service_status.extend(usr_lines);
                    } else {
                        service_status.push(format!(
                            "Servicio {unit}: no instalado (ni --system ni --user)"
                        ));
                    }
                }

                let mut j_lines = filter_journal_noise(
                    run_cmd_lines("journalctl", &["-u", unit, "-n", "30", "--no-pager"], 30).await,
                );
                if j_lines.is_empty() {
                    j_lines = filter_journal_noise(
                        run_cmd_lines(
                            "journalctl",
                            &["--user", "-u", unit, "-n", "30", "--no-pager"],
                            30,
                        )
                        .await,
                    );
                }
                journal_tail.extend(j_lines);
            }
        }

        #[cfg(target_os = "windows")]
        {
            let task = format!("tetherctl-{}", sanitize_profile_filename(profile_name));
            service_status = run_cmd_lines("schtasks", &["/Query", "/TN", &task, "/FO", "LIST"], 20).await;
        }
    }

    ServiceSnapshot {
        agent_state,
        profile_state,
        service_status,
        journal_tail,
    }
}

async fn run_cmd_lines(program: &str, args: &[&str], max_lines: usize) -> Vec<String> {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let Ok(output) = tokio::time::timeout(Duration::from_secs(3), cmd.output()).await else {
        return Vec::new();
    };
    let Ok(out) = output else {
        return Vec::new();
    };
    let text = if !out.stdout.is_empty() {
        String::from_utf8_lossy(&out.stdout).to_string()
    } else {
        String::from_utf8_lossy(&out.stderr).to_string()
    };
    text.lines()
        .map(str::trim_end)
        .filter(|l| !l.is_empty())
        .take(max_lines)
        .map(sanitize_text)
        .collect()
}

fn enforce_snapshot_budget(snap: &mut DiagSnapshot, diag_cfg: &DiagConfig) {
    let max_bytes = diag_cfg.max_snapshot_bytes;
    for _ in 0..8 {
        let cur_len = serde_json::to_vec(snap).map(|v| v.len()).unwrap_or(0);
        if cur_len <= max_bytes {
            break;
        }
        if snap.logs_tail.len() > 20 {
            let drain = snap.logs_tail.len() - 20;
            snap.logs_tail.drain(0..drain);
        } else if snap.services.journal_tail.len() > 20 {
            let drain = snap.services.journal_tail.len() - 20;
            snap.services.journal_tail.drain(0..drain);
        } else if snap.network.addrs.len() > 10 {
            snap.network.addrs.truncate(10);
            snap.network.routes.truncate(10);
            snap.network.listeners.truncate(10);
        } else {
            snap.logs_tail.truncate(5);
            snap.services.journal_tail.truncate(5);
            snap.services.service_status.truncate(5);
            break;
        }
    }
}

fn finalize_snapshot_hashes(snap: &mut DiagSnapshot) -> Result<()> {
    let summary_payload = serde_json::json!({
        "timestamp": snap.timestamp,
        "profile": snap.profile,
        "reason": snap.reason,
        "checks": snap.checks,
        "suggested_actions": snap.suggested_actions,
    });
    snap.summary_sha256 = sha256_hex(&serde_json::to_vec(&summary_payload)?);
    snap.snapshot_sha256.clear();
    let full_bytes = serde_json::to_vec(snap)?;
    snap.snapshot_sha256 = sha256_hex(&full_bytes);
    Ok(())
}

fn save_and_rotate_snapshot(
    diag_dir: &Path,
    profile_name: &str,
    snap: &DiagSnapshot,
    max_snapshots: usize,
) -> Result<()> {
    fs::create_dir_all(diag_dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(diag_dir, fs::Permissions::from_mode(0o700));
    }
    let safe = sanitize_profile_filename(profile_name);
    let stamp = Utc::now().format("%Y%m%dT%H%M%SZ");
    let unique_ts = format!("{stamp}-{:04x}", (Utc::now().timestamp_subsec_nanos() & 0xffff));
    let archived = diag_dir.join(format!("{safe}-{unique_ts}.json"));
    let latest = diag_dir.join(format!("{safe}-latest.json"));
    let body = serde_json::to_string_pretty(snap)?;

    atomic_write_0600(&archived, body.as_bytes())?;
    atomic_write_0600(&latest, body.as_bytes())?;

    // Rotate historical `<safe>-<timestamp>.json` snapshots (excluding `-latest.json`).
    let prefix = format!("{safe}-");
    let latest_name = format!("{safe}-latest.json");
    let mut history: Vec<(String, PathBuf)> = fs::read_dir(diag_dir)?
        .flatten()
        .filter_map(|e| {
            let path = e.path();
            let name = path.file_name()?.to_str()?.to_string();
            if name.starts_with(&prefix) && name.ends_with(".json") && name != latest_name {
                Some((name, path))
            } else {
                None
            }
        })
        .collect();
    history.sort_by(|a, b| b.0.cmp(&a.0));
    for (_, old_path) in history.into_iter().skip(max_snapshots.max(1)) {
        let _ = fs::remove_file(old_path);
    }
    Ok(())
}

pub fn atomic_write_0600(target: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(parent) = target.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    let tmp = target.with_extension("tmp");
    fs::write(&tmp, bytes)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600))?;
    }
    #[cfg(windows)]
    if target.exists() {
        let _ = fs::remove_file(target);
    }
    fs::rename(&tmp, target)?;
    Ok(())
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

/// Load the latest diagnostic snapshot for `profile` (or most recent snapshot overall if omitted).
pub fn load_latest_snapshot(profile: Option<&str>) -> Result<DiagSnapshot> {
    load_latest_snapshot_in_dir(&diag_dir_default(), profile)
}

pub fn load_latest_snapshot_in_dir(diag_dir: &Path, profile: Option<&str>) -> Result<DiagSnapshot> {
    if let Some(p) = profile.map(str::trim).filter(|s| !s.is_empty()) {
        let safe = sanitize_profile_filename(p);
        let latest = diag_dir.join(format!("{safe}-latest.json"));
        let raw = fs::read_to_string(&latest).with_context(|| {
            format!(
                "No existe snapshot diagnóstico para '{}' en {}",
                p,
                latest.display()
            )
        })?;
        return serde_json::from_str(&raw).context("Snapshot diagnóstico corrupto");
    }

    let mut candidates: Vec<(String, PathBuf)> = fs::read_dir(diag_dir)
        .with_context(|| format!("No hay snapshots en {}", diag_dir.display()))?
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            let name = p.file_name()?.to_str()?.to_string();
            if name.ends_with(".json") {
                Some((name, p))
            } else {
                None
            }
        })
        .collect();
    candidates.sort_by(|a, b| b.0.cmp(&a.0));
    let (_, newest) = candidates
        .into_iter()
        .next()
        .context("No se encontraron snapshots diagnósticos locales")?;
    let raw = fs::read_to_string(&newest)?;
    serde_json::from_str(&raw).context("Snapshot diagnóstico corrupto")
}

/// Clear diagnostic snapshots locally for a single profile or `--all`.
pub fn clear_diag_snapshots(profile: Option<&str>, all: bool) -> Result<Vec<PathBuf>> {
    clear_diag_snapshots_in_dir(&diag_dir_default(), profile, all)
}

pub fn clear_diag_snapshots_in_dir(
    diag_dir: &Path,
    profile: Option<&str>,
    all: bool,
) -> Result<Vec<PathBuf>> {
    let mut removed = Vec::new();
    if !diag_dir.exists() {
        return Ok(removed);
    }
    let filter_prefix = if all {
        None
    } else {
        let p = profile
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .context("Especifica --profile <nombre> o --all")?;
        Some(format!("{}-", sanitize_profile_filename(p)))
    };

    for entry in fs::read_dir(diag_dir)?.flatten() {
        let p = entry.path();
        if !p.is_file() {
            continue;
        }
        let Some(name) = p.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        let matches = match &filter_prefix {
            Some(pref) => name.starts_with(pref),
            None => true,
        };
        if matches && fs::remove_file(&p).is_ok() {
            removed.push(p);
        }
    }
    Ok(removed)
}

/// Build an offline rescue archive (`.zip` or `.tar.gz`) containing snapshots, sanitized state,
/// sanitized rotating logs, human `README.txt`, and `SHA256SUMS.txt`.
pub fn export_diag_bundle(profile: Option<&str>, out_path: &Path) -> Result<DiagExportSummary> {
    export_diag_bundle_from_dirs(&resolve_base_data_dir(), &diag_dir_default(), profile, out_path)
}

pub fn export_diag_bundle_from_dirs(
    base_dir: &Path,
    diag_dir: &Path,
    profile: Option<&str>,
    out_path: &Path,
) -> Result<DiagExportSummary> {
    let mut files: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut snapshots = Vec::new();

    if diag_dir.exists() {
        let pref = profile
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|p| format!("{}-", sanitize_profile_filename(p)));
        let mut entries: Vec<(String, PathBuf)> = fs::read_dir(diag_dir)?
            .flatten()
            .filter_map(|e| {
                let p = e.path();
                let name = p.file_name()?.to_str()?.to_string();
                if p.is_file()
                    && name.ends_with(".json")
                    && pref.as_ref().is_none_or(|pr| name.starts_with(pr))
                {
                    Some((name, p))
                } else {
                    None
                }
            })
            .collect();
        entries.sort_by(|a, b| a.0.cmp(&b.0));

        for (name, p) in entries {
            if let Ok(bytes) = fs::read(&p) {
                if let Ok(snap) = serde_json::from_slice::<DiagSnapshot>(&bytes) {
                    snapshots.push(snap);
                }
                files.insert(format!("snapshots/{name}"), bytes);
            }
        }
    }

    // Sanitized state JSONs (plus audit.log if present).
    let state_dir = if let Some(parent) = diag_dir.parent() {
        parent.to_path_buf()
    } else {
        base_dir.join("state")
    };
    if state_dir.exists() {
        for entry in fs::read_dir(&state_dir)?.flatten() {
            let p = entry.path();
            if p.is_file()
                && let Some(name) = p.file_name().and_then(|s| s.to_str())
                && (name.ends_with(".json") || name == "audit.log")
                && let Ok(text) = fs::read_to_string(&p)
            {
                let clean = sanitize_text(&text);
                files.insert(format!("state/{name}"), clean.into_bytes());
            }
        }
    }

    // Sanitized rotating logs.
    let logs_dir = base_dir.join("logs");
    if logs_dir.exists() {
        for entry in fs::read_dir(&logs_dir)?.flatten() {
            let p = entry.path();
            if p.is_file()
                && let Some(name) = p.file_name().and_then(|s| s.to_str())
                && name.starts_with("tetherctl.log")
                && let Ok(text) = fs::read_to_string(&p)
            {
                let clean = sanitize_text(&text);
                files.insert(format!("logs/{name}"), clean.into_bytes());
            }
        }
    }

    let readme = build_export_readme(profile, &snapshots);
    files.insert("README.txt".to_string(), readme.into_bytes());

    let mut sums = String::new();
    for (rel_path, data) in &files {
        sums.push_str(&format!("{}  {}\n", sha256_hex(data), rel_path));
    }
    files.insert("SHA256SUMS.txt".to_string(), sums.into_bytes());

    if let Some(parent) = out_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }

    let is_zip = out_path
        .extension()
        .and_then(|s| s.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"));

    let format = if is_zip {
        write_zip_archive(out_path, &files)?;
        "zip".to_string()
    } else {
        write_tar_gz_archive(out_path, &files)?;
        "tar.gz".to_string()
    };

    let archive_bytes = fs::read(out_path)?;
    Ok(DiagExportSummary {
        out_path: out_path.display().to_string(),
        format,
        files_included: files.len(),
        total_bytes: archive_bytes.len() as u64,
        sha256: sha256_hex(&archive_bytes),
    })
}

fn build_export_readme(profile: Option<&str>, snapshots: &[DiagSnapshot]) -> String {
    let mut out = String::new();
    out.push_str("=== PAQUETE DE DIAGNÓSTICO OFFLINE tetherctl (SALVAVIDAS) ===\n");
    out.push_str(&format!("Generado: {}\n", Utc::now().to_rfc3339()));
    out.push_str(&format!(
        "Perfil filtro: {}\nSnapshots incluidos: {}\n\n",
        profile.unwrap_or("todos"),
        snapshots.len()
    ));

    if let Some(last) = snapshots.last() {
        out.push_str(&format!(
            "--- ÚLTIMO SNAPSHOT ({} / reason={}) ---\n",
            last.timestamp, last.reason
        ));
        out.push_str(&format!(
            "Host: {} | SO: {} | Kernel: {}\n",
            last.host.hostname, last.host.os, last.host.kernel
        ));
        out.push_str("Checks:\n");
        for chk in &last.checks {
            let tag = match chk.status {
                CheckStatus::Pass => "PASS",
                CheckStatus::Warn => "WARN",
                CheckStatus::Fail => "FAIL",
            };
            out.push_str(&format!("  [{tag}] {:16} {}\n", chk.name, chk.detail));
        }
        if !last.suggested_actions.is_empty() {
            out.push_str("\nAcciones sugeridas:\n");
            for act in &last.suggested_actions {
                out.push_str(&format!("  - {act}\n"));
            }
        }
    }

    out.push_str(
        "\n--- PRIMEROS 5 MINUTOS AL RECUPERAR EL EQUIPO ---\n\
         1. Revisar 'link' y 'dhcp': si fallaron, hubo problema de cable Ethernet, VLAN o 802.1X.\n\
         2. Revisar 'dns_internal' y 'target_tcp': confirma si el hostname interno resolvió y alcanzó el portal.\n\
         3. Revisar 'vps_ssh_port' y 'known_hosts': confirma si el firewall del sitio permitió salir al puerto SSH del VPS.\n\
         4. Revisar 'control_channel' y 'logs/tetherctl.log': confirma que TETHER_AGENT_TOKEN estuvo cargado por systemd/Task Scheduler.\n",
    );
    out
}

fn write_tar_gz_archive(out_path: &Path, files: &BTreeMap<String, Vec<u8>>) -> Result<()> {
    let f = File::create(out_path)?;
    let enc = GzEncoder::new(f, Compression::default());
    let mut tar = tar::Builder::new(enc);
    for (rel, data) in files {
        let mut header = tar::Header::new_gnu();
        header.set_size(data.len() as u64);
        header.set_mode(0o600);
        header.set_cksum();
        tar.append_data(&mut header, rel, Cursor::new(data))?;
    }
    let enc = tar.into_inner()?;
    enc.finish()?;
    Ok(())
}

fn write_zip_archive(out_path: &Path, files: &BTreeMap<String, Vec<u8>>) -> Result<()> {
    let f = File::create(out_path)?;
    let mut zip = zip::ZipWriter::new(f);
    let opts = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .unix_permissions(0o600);
    for (rel, data) in files {
        zip.start_file(rel, opts)?;
        zip.write_all(data)?;
    }
    zip.finish()?;
    Ok(())
}

/// Import and verify a `.zip` or `.tar.gz` diagnostic bundle exported by `diag export` or `remote diag pull`.
pub fn import_diag_bundle(in_path: &Path) -> Result<DiagImportSummary> {
    let raw = fs::read(in_path)
        .with_context(|| format!("No se pudo leer archivo diagnóstico {}", in_path.display()))?;
    let is_zip = raw.starts_with(b"PK\x03\x04")
        || in_path
            .extension()
            .and_then(|s| s.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("zip"));

    let entries = if is_zip {
        read_zip_entries(&raw)?
    } else {
        read_tar_gz_entries(&raw)?
    };

    let mut verified = 0usize;
    let mut checksum_errors = Vec::new();
    if let Some(sums_bytes) = entries.get("SHA256SUMS.txt") {
        let sums_txt = String::from_utf8_lossy(sums_bytes);
        for line in sums_txt.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Some((expected_hash, rel)) = trimmed.split_once("  ") {
                match entries.get(rel.trim()) {
                    Some(data) => {
                        let actual = sha256_hex(data);
                        if actual == expected_hash.trim() {
                            verified += 1;
                        } else {
                            checksum_errors.push(format!("{rel}: SHA-256 no coincide"));
                        }
                    }
                    None => checksum_errors.push(format!("{rel}: archivo ausente en paquete")),
                }
            }
        }
    }

    let mut snapshots = Vec::new();
    let mut seen_ids: HashSet<String> = HashSet::new();
    for (name, bytes) in &entries {
        if name.starts_with("snapshots/")
            && name.ends_with(".json")
            && let Ok(snap) = serde_json::from_slice::<DiagSnapshot>(bytes)
        {
            let key = format!("{}:{}:{}", snap.profile, snap.timestamp, snap.snapshot_sha256);
            if seen_ids.insert(key) {
                snapshots.push(snap);
            }
        }
    }
    snapshots.sort_by(|a, b| a.timestamp.cmp(&b.timestamp));

    let readme_excerpt = entries
        .get("README.txt")
        .map(|b| {
            String::from_utf8_lossy(b)
                .lines()
                .take(40)
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default();

    Ok(DiagImportSummary {
        in_path: in_path.display().to_string(),
        verified_checksums: verified,
        checksum_errors,
        snapshots,
        readme_excerpt,
    })
}

fn read_tar_gz_entries(raw: &[u8]) -> Result<BTreeMap<String, Vec<u8>>> {
    let gz = GzDecoder::new(Cursor::new(raw));
    let mut tar = tar::Archive::new(gz);
    let mut map = BTreeMap::new();
    for entry in tar.entries()? {
        let mut entry = entry?;
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let path = entry.path()?.to_string_lossy().replace('\\', "/");
        let mut buf = Vec::new();
        entry.read_to_end(&mut buf)?;
        map.insert(path, buf);
    }
    Ok(map)
}

fn read_zip_entries(raw: &[u8]) -> Result<BTreeMap<String, Vec<u8>>> {
    let mut zip = zip::ZipArchive::new(Cursor::new(raw))?;
    let mut map = BTreeMap::new();
    for idx in 0..zip.len() {
        let mut f = zip.by_index(idx)?;
        if !f.is_file() {
            continue;
        }
        let name = f.name().replace('\\', "/");
        let mut buf = Vec::new();
        f.read_to_end(&mut buf)?;
        map.insert(name, buf);
    }
    Ok(map)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn diag_collect_works_offline_rotates_and_roundtrips_tar_and_zip() {
        let tmp = std::env::temp_dir().join(format!("tetherctl-diag-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let state_dir = tmp.join("state");
        let diag_dir = state_dir.join("diag");
        let logs_dir = tmp.join("logs");
        fs::create_dir_all(&diag_dir).unwrap();
        fs::create_dir_all(&logs_dir).unwrap();

        let cfg_path = tmp.join("tether.toml");
        let toml_body = r#"
[diag]
enabled = true
on_fail = true
max_snapshots = 2
interval_secs = 60
include_system_info = false
max_snapshot_bytes = 65536

[profiles.sede]
mode = "reverse"
ssh_host = "198.51.100.254"
ssh_port = 8080
ssh_user = "root"
local_bind = "198.51.100.10:80"
remote_bind = "127.0.0.1:9000"
health_url = "http://198.51.100.10/visionweb/login.php"
"#;
        fs::write(&cfg_path, toml_body).unwrap();
        let cfg = Config::load(&cfg_path).unwrap();

        // Write a fake log line containing a secret token to confirm export sanitization.
        fs::write(
            logs_dir.join("tetherctl.log"),
            "2026-12-17T10:00:00Z INFO Authorization: Bearer SUPER_SECRET_999 token=XYZ123\n",
        )
        .unwrap();

        // Create 3 snapshots; max_snapshots = 2 must keep only 2 archived + 1 latest.json.
        for i in 0..3 {
            let reason = format!("fail-{i}");
            let snap = collect_diag_snapshot_in_dir(&cfg_path, &cfg, "sede", &reason, &diag_dir)
                .await
                .expect("offline diag collect must succeed even without connectivity");
            assert_eq!(snap.profile, "sede");
            assert!(!snap.snapshot_sha256.is_empty());
            assert!(snap.checks.iter().any(|c| c.name == "target_tcp"));
            assert!(snap.checks.iter().any(|c| c.name == "vps_ssh_port"));
        }

        let archived_count = fs::read_dir(&diag_dir)
            .unwrap()
            .flatten()
            .filter(|e| {
                let n = e.file_name().to_string_lossy().to_string();
                n.starts_with("sede-") && n.ends_with(".json") && n != "sede-latest.json"
            })
            .count();
        assert_eq!(archived_count, 2);

        let latest = load_latest_snapshot_in_dir(&diag_dir, Some("sede")).unwrap();
        assert_eq!(latest.reason, "fail-2");

        // Verify tar.gz export -> import + SHA-256 verification.
        let tar_path = tmp.join("diag-sede.tar.gz");
        let exp_tar = export_diag_bundle_from_dirs(&tmp, &diag_dir, Some("sede"), &tar_path).unwrap();
        assert_eq!(exp_tar.format, "tar.gz");
        let imp_tar = import_diag_bundle(&tar_path).unwrap();
        assert!(imp_tar.checksum_errors.is_empty());
        assert!(imp_tar.verified_checksums >= 4);
        assert!(!imp_tar.snapshots.is_empty());

        // Verify zip export -> import + secret redaction inside logs.
        let zip_path = tmp.join("diag-sede.zip");
        let exp_zip = export_diag_bundle_from_dirs(&tmp, &diag_dir, Some("sede"), &zip_path).unwrap();
        assert_eq!(exp_zip.format, "zip");
        let imp_zip = import_diag_bundle(&zip_path).unwrap();
        assert!(imp_zip.checksum_errors.is_empty());
        let entries = read_zip_entries(&fs::read(&zip_path).unwrap()).unwrap();
        let exported_log = String::from_utf8_lossy(entries.get("logs/tetherctl.log").unwrap());
        assert!(!exported_log.contains("SUPER_SECRET_999"));
        assert!(!exported_log.contains("XYZ123"));

        // Verify size truncation keeps snapshot under tight max_snapshot_bytes.
        let mut tight_snap = latest.clone();
        tight_snap.logs_tail = (0..300).map(|i| format!("log-line-{i}-payload-padding-0123456789abcdef")).collect();
        let tight_cfg = DiagConfig {
            max_snapshot_bytes: 4096,
            ..Default::default()
        };
        enforce_snapshot_budget(&mut tight_snap, &tight_cfg);
        assert!(tight_snap.logs_tail.len() <= 20);

        let cleared = clear_diag_snapshots_in_dir(&diag_dir, Some("sede"), false).unwrap();
        assert_eq!(cleared.len(), 3);
        let _ = fs::remove_dir_all(&tmp);
    }
}
