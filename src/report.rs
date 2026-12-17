use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::path::Path;

use anyhow::{Context, Result};
use chrono::{DateTime, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::cloud::{BILLING_WARNING, CloudInstanceState};
use crate::config::{ProfileConfig, TunnelMode};
use crate::health::{HealthResult, sanitize_text, sanitize_url};
use crate::supervisor::{ProfileRuntimeState, SanitizedError, TunnelState, format_duration};

const ALLOWLIST_DISPLAY_HEADERS: [&str; 3] = ["Server", "X-Powered-By", "Content-Type"];

/// Technical diagnostic report for a tunnel profile (JSON & Markdown).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TunnelReport {
    pub timestamp: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pru_id: Option<String>,
    pub profile: String,
    pub mode: TunnelMode,
    pub lifecycle_mode: String,
    pub local_bind: String,
    pub remote_bind: String,
    pub ssh_host: String,
    pub ssh_port: u16,
    pub tunnel_port_active: Option<u16>,
    pub state: TunnelState,
    pub pid: Option<u32>,
    pub session_started_at: Option<String>,
    pub session_ended_at: Option<String>,
    pub uptime_secs: Option<u64>,
    pub uptime: String,
    pub effective_uptime: String,
    pub restart_count: u64,
    pub reconnect_count: u64,
    pub cloud: Option<CloudReportSummary>,
    pub last_health: Option<HealthReportSummary>,
    pub recent_errors: Vec<SanitizedError>,
    pub sanitized_payload_sha256: String,
    pub registro_pruebas_row: String,
}

/// Sanitized cloud instance section included inside `TunnelReport`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CloudReportSummary {
    pub provider: String,
    pub instance_id: String,
    pub ip: String,
    pub region: String,
    pub plan: String,
    pub os: String,
    pub label: String,
    pub status: String,
    pub created_at: String,
    pub uptime_hours: f64,
    pub hourly_rate_usd: f64,
    pub estimated_cost_usd: f64,
    pub max_cost_usd: Option<f64>,
    pub ttl_hours: u64,
    pub ttl_remaining: String,
    pub billing_notice: String,
}

/// Sanitized health check section included inside `TunnelReport`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HealthReportSummary {
    pub checked_at: String,
    pub url: String,
    pub reachable: bool,
    pub http_status: Option<u16>,
    pub status_text: Option<String>,
    pub latency_ms: u64,
    pub headers: BTreeMap<String, String>,
    pub error: Option<String>,
}

/// Build a sanitized `TunnelReport` from runtime state, optional cloud state, optional fresh health probe,
/// and optional test case ID (`--pru-id`).
pub fn build_report(
    profile_name: &str,
    profile: &ProfileConfig,
    runtime: &ProfileRuntimeState,
    cloud_state: Option<&CloudInstanceState>,
    fresh_health: Option<HealthResult>,
    pru_id: Option<&str>,
) -> TunnelReport {
    let now: DateTime<Utc> = Utc::now();
    let uptime_secs = runtime.uptime_secs(now);
    let uptime = uptime_secs
        .map(format_duration)
        .unwrap_or_else(|| "-".to_string());

    let effective_uptime = match (runtime.started_at, runtime.session_ended_at) {
        (Some(start), Some(end)) => {
            let secs = end.signed_duration_since(start).num_seconds().max(0) as u64;
            format_duration(secs)
        }
        (Some(start), None) if runtime.state != TunnelState::Stopped => {
            let secs = now.signed_duration_since(start).num_seconds().max(0) as u64;
            format_duration(secs)
        }
        _ => uptime.clone(),
    };

    let cloud = cloud_state.map(|c| {
        let hours = c.uptime_hours(now);
        let cost = c.estimated_cost_usd(now);
        CloudReportSummary {
            provider: sanitize_text(&c.provider),
            instance_id: sanitize_text(&c.instance_id),
            ip: sanitize_text(&c.ip),
            region: sanitize_text(&c.region),
            plan: sanitize_text(&c.plan),
            os: sanitize_text(&c.os),
            label: sanitize_text(&c.label),
            status: sanitize_text(&c.status),
            created_at: c.created_at.to_rfc3339_opts(SecondsFormat::Secs, true),
            uptime_hours: (hours * 100.0).round() / 100.0,
            hourly_rate_usd: c.hourly_rate_usd,
            estimated_cost_usd: (cost * 10000.0).round() / 10000.0,
            max_cost_usd: c.max_cost_usd,
            ttl_hours: c.ttl_hours,
            ttl_remaining: c.format_ttl_remaining(now),
            billing_notice: BILLING_WARNING.to_string(),
        }
    });

    let health_src = fresh_health.or_else(|| runtime.last_health.clone());
    let last_health = health_src.map(|h| {
        let mut safe_headers = BTreeMap::new();
        for (k, v) in h.headers {
            if ALLOWLIST_DISPLAY_HEADERS.contains(&k.as_str()) {
                safe_headers.insert(k, sanitize_text(&v));
            }
        }
        HealthReportSummary {
            checked_at: h.checked_at.to_rfc3339_opts(SecondsFormat::Secs, true),
            url: sanitize_url(&h.url),
            reachable: h.reachable,
            http_status: h.http_status,
            status_text: h.status_text.map(|s| sanitize_text(&s)),
            latency_ms: h.latency_ms,
            headers: safe_headers,
            error: h.error.map(|e| sanitize_text(&e)),
        }
    });

    let recent_errors: Vec<SanitizedError> = runtime
        .recent_errors
        .iter()
        .map(|e| SanitizedError {
            timestamp: e.timestamp,
            message: sanitize_text(&e.message),
            stderr_tail: e.stderr_tail.iter().map(|l| sanitize_text(l)).collect(),
        })
        .collect();

    let (ssh_host, ssh_port) = if let Some(c) = cloud_state
        && profile.ssh_host.trim().eq_ignore_ascii_case("auto")
    {
        (c.ip.clone(), c.tunnel_port)
    } else {
        (profile.ssh_host.clone(), profile.ssh_port)
    };

    let tunnel_port_active = runtime
        .active_tunnel_port
        .or_else(|| cloud_state.map(|c| c.tunnel_port))
        .or(Some(ssh_port));

    let session_started_at = runtime
        .started_at
        .map(|dt| dt.to_rfc3339_opts(SecondsFormat::Secs, true));
    let session_ended_at = runtime
        .session_ended_at
        .map(|dt| dt.to_rfc3339_opts(SecondsFormat::Secs, true));

    let sanitized_payload_sha256 = compute_sanitized_payload_sha256(
        profile_name,
        runtime.state,
        tunnel_port_active,
        last_health.as_ref(),
        cloud.as_ref(),
    );

    let clean_pru_id = pru_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(sanitize_text);

    let http_col = last_health
        .as_ref()
        .and_then(|h| h.http_status)
        .map(|c| c.to_string())
        .unwrap_or_else(|| "ERR".to_string());
    let latency_col = last_health
        .as_ref()
        .map(|h| format!("{} ms", h.latency_ms))
        .unwrap_or_else(|| "-".to_string());
    let cost_col = cloud
        .as_ref()
        .map(|c| format!("${:.4}", c.estimated_cost_usd))
        .unwrap_or_else(|| "$0.0000".to_string());
    let row_id = clean_pru_id.as_deref().unwrap_or("PRU-AUTO");
    let ts_str = now.to_rfc3339_opts(SecondsFormat::Secs, true);
    let short_sha = &sanitized_payload_sha256[..12.min(sanitized_payload_sha256.len())];
    let registro_pruebas_row = format!(
        "| {row_id} | {ts_str} | {profile_name} | {} | {} | {} | {http_col} | {latency_col} | {effective_uptime} | {cost_col} | `{short_sha}` |",
        profile.mode,
        runtime.state,
        tunnel_port_active
            .map(|p| p.to_string())
            .unwrap_or_else(|| "-".to_string()),
    );

    TunnelReport {
        timestamp: ts_str,
        pru_id: clean_pru_id,
        profile: profile_name.to_string(),
        mode: profile.mode,
        lifecycle_mode: profile.lifecycle_mode_label().to_string(),
        local_bind: profile.local_bind.clone(),
        remote_bind: profile.remote_bind.clone(),
        ssh_host,
        ssh_port,
        tunnel_port_active,
        state: runtime.state,
        pid: runtime.tunnel_pid.or(runtime.supervisor_pid),
        session_started_at,
        session_ended_at,
        uptime_secs,
        uptime,
        effective_uptime,
        restart_count: runtime.restart_count,
        reconnect_count: runtime.restart_count,
        cloud,
        last_health,
        recent_errors,
        sanitized_payload_sha256,
        registro_pruebas_row,
    }
}

/// Compute SHA-256 hex digest over canonicalized sanitized state + whitelisted headers.
pub fn compute_sanitized_payload_sha256(
    profile: &str,
    state: TunnelState,
    tunnel_port_active: Option<u16>,
    last_health: Option<&HealthReportSummary>,
    cloud: Option<&CloudReportSummary>,
) -> String {
    let canonical = serde_json::json!({
        "profile": profile,
        "state": state,
        "tunnel_port_active": tunnel_port_active,
        "headers": last_health.map(|h| &h.headers),
        "http_status": last_health.and_then(|h| h.http_status),
        "cloud_instance_id": cloud.map(|c| &c.instance_id),
        "cloud_ip": cloud.map(|c| &c.ip),
    });
    let bytes = serde_json::to_vec(&canonical).unwrap_or_default();
    let mut hasher = Sha256::new();
    hasher.update(&bytes);
    hex::encode(hasher.finalize())
}

/// Render the technical report in Markdown format without exposing secrets.
pub fn render_markdown(report: &TunnelReport) -> String {
    let mut md = String::new();
    let _ = writeln!(md, "# Reporte Técnico de Túnel SSH — `{}`", report.profile);
    let _ = writeln!(md);
    let _ = writeln!(md, "- **Timestamp (ISO-8601):** `{}`", report.timestamp);
    if let Some(id) = &report.pru_id {
        let _ = writeln!(md, "- **ID de Prueba:** `{id}`");
    }
    let _ = writeln!(md, "- **Perfil:** `{}`", report.profile);
    let _ = writeln!(md, "- **Modo:** `{}` ({})", report.mode, report.lifecycle_mode);
    let _ = writeln!(md, "- **Estado:** `{}`", report.state);
    let _ = writeln!(
        md,
        "- **PID:** `{}`",
        report
            .pid
            .map(|p| p.to_string())
            .unwrap_or_else(|| "-".to_string())
    );
    let _ = writeln!(
        md,
        "- **Inicio de sesión:** `{}`",
        report.session_started_at.as_deref().unwrap_or("-")
    );
    let _ = writeln!(
        md,
        "- **Fin de sesión:** `{}`",
        report.session_ended_at.as_deref().unwrap_or("-")
    );
    let _ = writeln!(md, "- **Uptime efectivo:** `{}`", report.effective_uptime);
    let _ = writeln!(md, "- **Reconexiones:** `{}`", report.reconnect_count);
    let _ = writeln!(
        md,
        "- **Puerto túnel activo:** `{}`",
        report
            .tunnel_port_active
            .map(|p| p.to_string())
            .unwrap_or_else(|| "-".to_string())
    );
    let _ = writeln!(
        md,
        "- **SHA-256 (payload sanitizado):** `{}`",
        report.sanitized_payload_sha256
    );
    let _ = writeln!(md);

    let _ = writeln!(md, "## Endpoints");
    let _ = writeln!(md);
    let _ = writeln!(md, "| Campo | Valor |");
    let _ = writeln!(md, "| --- | --- |");
    let _ = writeln!(md, "| Servidor SSH | `{}:{}` |", report.ssh_host, report.ssh_port);
    let _ = writeln!(md, "| Bind Local | `{}` |", report.local_bind);
    let _ = writeln!(md, "| Bind Remoto | `{}` |", report.remote_bind);
    let _ = writeln!(md);

    let _ = writeln!(md, "## Instancia Cloud");
    let _ = writeln!(md);
    if let Some(c) = &report.cloud {
        let _ = writeln!(md, "| Campo | Valor |");
        let _ = writeln!(md, "| --- | --- |");
        let _ = writeln!(md, "| Proveedor | `{}` |", c.provider);
        let _ = writeln!(md, "| Instance ID | `{}` |", c.instance_id);
        let _ = writeln!(md, "| IP | `{}` |", c.ip);
        let _ = writeln!(md, "| Región | `{}` |", c.region);
        let _ = writeln!(md, "| Plan | `{}` |", c.plan);
        let _ = writeln!(md, "| Estado | `{}` |", c.status);
        let _ = writeln!(md, "| Creada | `{}` |", c.created_at);
        let _ = writeln!(md, "| Horas activas | `{:.2} h` |", c.uptime_hours);
        let _ = writeln!(md, "| Tarifa/hora | `${:.4} USD/h` |", c.hourly_rate_usd);
        let _ = writeln!(md, "| Costo estimado | `${:.4} USD` |", c.estimated_cost_usd);
        if let Some(cap) = c.max_cost_usd {
            let _ = writeln!(md, "| Tope max_cost_usd | `${:.2} USD` |", cap);
        }
        let _ = writeln!(md, "| TTL restante | `{}` |", c.ttl_remaining);
        let _ = writeln!(md);
        let _ = writeln!(md, "> **{}**", c.billing_notice);
    } else {
        let _ = writeln!(md, "_Sin instancia cloud asociada._");
    }
    let _ = writeln!(md);

    let _ = writeln!(md, "## Último Health Check");
    let _ = writeln!(md);
    if let Some(h) = &report.last_health {
        let status_label = match (h.http_status, &h.status_text) {
            (Some(code), Some(txt)) => format!("{code} {txt}"),
            (Some(code), None) => code.to_string(),
            (None, _) => "ERROR".to_string(),
        };
        let _ = writeln!(md, "- **URL:** `{}`", h.url);
        let _ = writeln!(md, "- **Verificado:** `{}`", h.checked_at);
        let _ = writeln!(md, "- **Alcanzable:** `{}`", h.reachable);
        let _ = writeln!(md, "- **Estado HTTP:** `{status_label}`");
        let _ = writeln!(md, "- **Latencia:** `{} ms`", h.latency_ms);
        if let Some(err) = &h.error {
            let _ = writeln!(md, "- **Error:** `{}`", err.replace('`', "'"));
        }
        let _ = writeln!(md);
        if h.headers.is_empty() {
            let _ = writeln!(md, "_Sin cabeceras no sensibles registradas._");
        } else {
            let _ = writeln!(md, "### Cabeceras no sensibles");
            let _ = writeln!(md);
            let _ = writeln!(md, "| Cabecera | Valor |");
            let _ = writeln!(md, "| --- | --- |");
            for (k, v) in &h.headers {
                let _ = writeln!(md, "| `{k}` | `{}` |", v.replace('|', "\\|"));
            }
        }
    } else {
        let _ = writeln!(md, "_No se registró ningún health check._");
    }
    let _ = writeln!(md);

    let _ = writeln!(md, "## Fila para `registro_pruebas.md`");
    let _ = writeln!(md);
    let _ = writeln!(
        md,
        "| ID | Fecha (UTC) | Perfil | Modo | Estado | Puerto | HTTP | Latencia | Uptime | Costo | SHA-256 |"
    );
    let _ = writeln!(md, "| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |");
    let _ = writeln!(md, "{}", report.registro_pruebas_row);
    let _ = writeln!(md);

    let _ = writeln!(md, "## Errores Recientes (Sanitizados)");
    let _ = writeln!(md);
    if report.recent_errors.is_empty() {
        let _ = writeln!(md, "_Sin errores recientes._");
    } else {
        for err in &report.recent_errors {
            let ts = err.timestamp.to_rfc3339_opts(SecondsFormat::Secs, true);
            let _ = writeln!(md, "- `{ts}` — {}", err.message);
            if !err.stderr_tail.is_empty() {
                let tail_joined = err.stderr_tail.join(" | ");
                let _ = writeln!(md, "  - `stderr_tail`: `{tail_joined}`");
            }
        }
    }

    md
}

/// Render the technical report as pretty JSON.
pub fn render_json(report: &TunnelReport) -> Result<String> {
    serde_json::to_string_pretty(report).context("Error serializando reporte JSON")
}

/// Write Markdown and/or JSON report files to disk.
pub fn write_reports(
    report: &TunnelReport,
    out_md: Option<&Path>,
    out_json: Option<&Path>,
) -> Result<()> {
    if let Some(md_path) = out_md {
        if let Some(parent) = md_path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }
        let md = render_markdown(report);
        fs::write(md_path, md)
            .with_context(|| format!("No se pudo escribir reporte Markdown en {}", md_path.display()))?;
    }

    if let Some(json_path) = out_json {
        if let Some(parent) = json_path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }
        let json = render_json(report)?;
        fs::write(json_path, json)
            .with_context(|| format!("No se pudo escribir reporte JSON en {}", json_path.display()))?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::SshBackend;

    #[test]
    fn report_includes_v03_fields_sha256_registro_row_and_strips_secrets() {
        let profile = ProfileConfig {
            mode: TunnelMode::Local,
            ssh_host: "auto".to_string(),
            ssh_port: 22,
            tunnel_port: Some(8080),
            tunnel_ports: vec![8080, 443],
            ssh_user: "root".to_string(),
            identity_file: Some("~/.ssh/id_ed25519".to_string()),
            local_bind: "127.0.0.1:8080".to_string(),
            remote_bind: "127.0.0.1:9000".to_string(),
            health_url: Some("http://127.0.0.1:8080/login.php".to_string()),
            check_interval_secs: 20,
            max_failures: 3,
            backend: SshBackend::Russh,
            known_hosts_file: None,
            cloud_ttl_hours: 48,
            auto_destroy_on_stop: false,
            label_prefix: "tether".to_string(),
            cloud_region: None,
            cloud_plan: None,
            cloud_os: None,
            duckdns_domain: None,
            remote_agent: Some("endpoint-c".to_string()),
            max_cost_usd: Some(2.0),
            keepalive_jitter_secs: 0,
            proxy_command: None,
        };

        let mut headers = BTreeMap::new();
        headers.insert("Server".to_string(), "nginx/1.24".to_string());
        headers.insert("Set-Cookie".to_string(), "SECRET_COOKIE=123".to_string());

        let health = HealthResult {
            checked_at: Utc::now(),
            url: "http://user:pass@127.0.0.1:8080/login.php?token=secret".to_string(),
            reachable: true,
            http_status: Some(200),
            status_text: Some("OK".to_string()),
            latency_ms: 14,
            headers,
            error: None,
        };

        let cloud = CloudInstanceState {
            profile: "lab-http".to_string(),
            provider: "vultr".to_string(),
            instance_id: "inst-xyz-77".to_string(),
            ip: "203.0.113.77".to_string(),
            region: "mia".to_string(),
            plan: "vc2-1c-1gb".to_string(),
            os: "ubuntu-24.04".to_string(),
            created_at: Utc::now() - chrono::Duration::hours(5),
            label: "tether-lab-http".to_string(),
            tunnel_port: 8080,
            tunnel_ports: vec![8080, 443],
            ttl_hours: 48,
            hourly_rate_usd: 0.007,
            max_cost_usd: Some(2.0),
            tags: vec!["profile:lab-http".to_string()],
            status: "active".to_string(),
        };

        let runtime = ProfileRuntimeState {
            profile: "lab-http".to_string(),
            mode: TunnelMode::Local,
            local_bind: profile.local_bind.clone(),
            remote_bind: profile.remote_bind.clone(),
            ssh_host: "203.0.113.77".to_string(),
            ssh_port: 8080,
            active_tunnel_port: Some(443),
            control_channel_connected: true,
            remote_endpoint_name: Some("endpoint-c".to_string()),
            state: TunnelState::Running,
            supervisor_pid: Some(4242),
            tunnel_pid: Some(4343),
            started_at: Some(Utc::now() - chrono::Duration::minutes(10)),
            session_ended_at: None,
            updated_at: Utc::now(),
            restart_count: 2,
            consecutive_failures: 0,
            last_health: Some(health),
            latency_history: vec![12, 14],
            recent_errors: vec![SanitizedError {
                timestamp: Utc::now(),
                message: "Authorization: Bearer supersecret TETHER_VULTR_API_KEY=vultrsecret"
                    .to_string(),
                stderr_tail: vec!["Authorization: Bearer supersecret".to_string()],
            }],
        };

        let report = build_report(
            "lab-http",
            &profile,
            &runtime,
            Some(&cloud),
            None,
            Some("PRU-007"),
        );
        let json_str = render_json(&report).unwrap();
        let md_str = render_markdown(&report);

        assert_eq!(report.sanitized_payload_sha256.len(), 64);
        assert!(report.registro_pruebas_row.starts_with("| PRU-007 |"));
        assert!(!json_str.contains("SECRET_COOKIE"));
        assert!(!json_str.contains("supersecret"));
        assert!(!json_str.contains("vultrsecret"));
        assert!(md_str.contains("PRU-007"));
        assert!(md_str.contains("registro_pruebas.md"));
        assert!(md_str.contains("443"));

        let parsed: serde_json::Value = serde_json::from_str(&json_str).unwrap();
        assert_eq!(parsed["tunnel_port_active"], 443);
        assert_eq!(parsed["reconnect_count"], 2);
        assert!(parsed["sanitized_payload_sha256"].as_str().unwrap().len() == 64);
    }
}
