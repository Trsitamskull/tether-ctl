use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use russh::Disconnect;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use crate::cloud::CloudStateStore;
use crate::config::{Config, expand_tilde};
use crate::health::sanitize_text;
use crate::rpc::{
    PROTOCOL_VERSION, RpcRequest, decode_response, encode_frame, resolve_agent_token,
};
use crate::ssh::{connect_russh_session, open_direct_tcpip_channel};

/// Resolved SSH + RPC control coordinates for reaching a remote endpoint agent via the VPS.
#[derive(Debug, Clone)]
pub struct RemoteTarget {
    pub name: String,
    pub ssh_host: String,
    pub ssh_port: u16,
    pub ssh_user: String,
    pub identity_file: Option<PathBuf>,
    pub known_hosts: PathBuf,
    pub control_port: u16,
    pub token_env: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EndpointSummary {
    pub name: String,
    pub ssh_host: String,
    pub ssh_port: u16,
    pub control_port: u16,
    pub token_env: String,
}

/// List configured `[endpoints.*]` and legacy `[remote_endpoints.*]` entries.
pub fn list_configured_endpoints(cfg: &Config) -> Vec<EndpointSummary> {
    let mut merged: BTreeMap<String, EndpointSummary> = BTreeMap::new();
    for (name, ep) in &cfg.remote_endpoints {
        merged.insert(
            name.clone(),
            EndpointSummary {
                name: name.clone(),
                ssh_host: ep.ssh_host.clone(),
                ssh_port: ep.ssh_port,
                control_port: ep.control_port,
                token_env: ep.token_env.clone(),
            },
        );
    }
    for (name, ep) in &cfg.endpoints {
        merged.insert(
            name.clone(),
            EndpointSummary {
                name: name.clone(),
                ssh_host: ep.vps_host.clone(),
                ssh_port: ep.vps_port,
                control_port: ep.control_port,
                token_env: ep.token_env.clone(),
            },
        );
    }
    merged.into_values().collect()
}

/// Resolve a `RemoteTarget` from explicit `--endpoint`, `profile.remote_agent`, `[endpoints.*]`,
/// `[remote_endpoints.*]`, or `[agent]`.
pub fn resolve_remote_target(
    cfg: &Config,
    endpoint_opt: Option<&str>,
    profile_opt: Option<&str>,
) -> Result<RemoteTarget> {
    let profile_cfg = profile_opt.and_then(|p| cfg.profiles.get(p));
    let endpoint_name = endpoint_opt
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            profile_cfg
                .and_then(|p| p.remote_agent.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .or_else(|| cfg.endpoints.keys().next().map(String::as_str))
        .or_else(|| cfg.remote_endpoints.keys().next().map(String::as_str));

    if let Some(name) = endpoint_name
        && let Some(ep) = cfg.endpoints.get(name)
    {
        let host = resolve_auto_host(&ep.vps_host, profile_opt);
        let identity_file = ep
            .identity_file
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(expand_tilde)
            .transpose()?;
        let known_hosts = match &ep.known_hosts_file {
            Some(p) if !p.trim().is_empty() => expand_tilde(p)?,
            _ => expand_tilde("~/.ssh/known_hosts")?,
        };
        return Ok(RemoteTarget {
            name: name.to_string(),
            ssh_host: host,
            ssh_port: ep.vps_port,
            ssh_user: ep.vps_user.clone(),
            identity_file,
            known_hosts,
            control_port: ep.control_port,
            token_env: ep.token_env.clone(),
        });
    }

    if let Some(name) = endpoint_name
        && let Some(ep) = cfg.remote_endpoints.get(name)
    {
        let host = resolve_auto_host(&ep.ssh_host, profile_opt);
        let identity_file = ep
            .identity_file
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(expand_tilde)
            .transpose()?;
        let known_hosts = match &ep.known_hosts_file {
            Some(p) if !p.trim().is_empty() => expand_tilde(p)?,
            _ => expand_tilde("~/.ssh/known_hosts")?,
        };
        return Ok(RemoteTarget {
            name: name.to_string(),
            ssh_host: host,
            ssh_port: ep.ssh_port,
            ssh_user: ep.ssh_user.clone(),
            identity_file,
            known_hosts,
            control_port: ep.control_port,
            token_env: ep.token_env.clone(),
        });
    }

    if let Some(ag) = &cfg.agent {
        let host = if ag.ssh_host.trim().eq_ignore_ascii_case("auto") {
            profile_opt
                .and_then(|p| CloudStateStore::default_store().load_state(p))
                .map(|c| c.ip)
                .context("El agente usa ssh_host='auto' sin instancia cloud activa")?
        } else {
            ag.ssh_host.clone()
        };
        return Ok(RemoteTarget {
            name: endpoint_name
                .map(ToString::to_string)
                .unwrap_or_else(|| ag.effective_name()),
            ssh_host: host,
            ssh_port: ag.ssh_port,
            ssh_user: ag.ssh_user.clone(),
            identity_file: ag.expanded_identity_file()?,
            known_hosts: ag.expanded_known_hosts()?,
            control_port: ag.control_port,
            token_env: ag.token_env.clone(),
        });
    }

    bail!(
        "No se encontró endpoint remoto. Configura [endpoints.<nombre>] en tether.toml o pasa --endpoint."
    )
}

fn resolve_auto_host(raw: &str, profile_opt: Option<&str>) -> String {
    if raw.trim().eq_ignore_ascii_case("auto") {
        profile_opt
            .and_then(|p| CloudStateStore::default_store().load_state(p))
            .map(|c| c.ip)
            .unwrap_or_else(|| raw.to_string())
    } else {
        raw.to_string()
    }
}

/// Execute one authenticated JSON-RPC call against a remote agent through an SSH `-L` (`direct-tcpip`)
/// channel over the VPS (`-N`, zero shell/exec).
pub async fn call_remote_rpc(
    target: &RemoteTarget,
    method: &str,
    params: Value,
) -> Result<Value> {
    call_remote_rpc_with_token(target, method, params, None).await
}

/// Variant of `call_remote_rpc` that accepts an optional explicit in-memory token without
/// mutating process environment variables.
pub async fn call_remote_rpc_with_token(
    target: &RemoteTarget,
    method: &str,
    params: Value,
    token_override: Option<&str>,
) -> Result<Value> {
    let token = match token_override.map(str::trim).filter(|s| !s.is_empty()) {
        Some(t) => t.to_string(),
        None => resolve_agent_token(&target.token_env)?,
    };

    let (handle, _disconnect_rx) = connect_russh_session(
        &target.ssh_host,
        target.ssh_port,
        &target.ssh_user,
        target.identity_file.as_deref(),
        &target.known_hosts,
        false,
        None,
        0,
        None,
    )
    .await
    .with_context(|| {
        format!(
            "No se pudo conectar por SSH al VPS {}:{} para alcanzar endpoint '{}'",
            target.ssh_host, target.ssh_port, target.name
        )
    })?;

    let stream = open_direct_tcpip_channel(&handle, "127.0.0.1", target.control_port)
        .await
        .with_context(|| {
            format!(
                "El canal de control del endpoint '{}' no está escuchando en 127.0.0.1:{} del VPS",
                target.name, target.control_port
            )
        })?;

    let (read_half, mut write_half) = tokio::io::split(stream);
    let mut reader = BufReader::new(read_half);

    let hello_req = RpcRequest::new(
        1,
        "hello",
        serde_json::json!({
            "protocol_version": PROTOCOL_VERSION,
            "token": token,
        }),
    );
    write_half.write_all(&encode_frame(&hello_req)?).await?;
    write_half.flush().await?;

    let mut hello_line = String::new();
    let read_res = tokio::time::timeout(Duration::from_secs(10), reader.read_line(&mut hello_line))
        .await
        .with_context(|| {
            format!(
                "Timeout esperando handshake del agente remoto en 127.0.0.1:{} del VPS (posible sesión sshd zombi en el VPS tras cambio Wi-Fi/Ethernet si ClientAliveInterval=0; verifica 'sshd -T | grep clientalive' y 'ss -tlnp' en el VPS)",
                target.control_port
            )
        })??;
    if read_res == 0 {
        bail!("El agente remoto cerró la conexión durante handshake");
    }
    let hello_resp = decode_response(&hello_line)?;
    if let Some(err) = hello_resp.error {
        let _ = handle
            .disconnect(Disconnect::ByApplication, "hello rejected", "en")
            .await;
        bail!(
            "Handshake remoto rechazado ({}): {}",
            err.code,
            sanitize_text(&err.message)
        );
    }

    let rpc_req = RpcRequest::new(2, method, params);
    write_half.write_all(&encode_frame(&rpc_req)?).await?;
    write_half.flush().await?;

    let mut resp_line = String::new();
    let resp_len = tokio::time::timeout(Duration::from_secs(20), reader.read_line(&mut resp_line))
        .await
        .context("Timeout esperando respuesta JSON-RPC del agente remoto")??;
    if resp_len == 0 {
        bail!("El agente remoto cerró la conexión sin responder a '{method}'");
    }
    let resp = decode_response(&resp_line)?;
    let _ = handle
        .disconnect(Disconnect::ByApplication, "remote rpc done", "en")
        .await;

    if let Some(err) = resp.error {
        let hint_suffix = err
            .data
            .as_ref()
            .and_then(|d| d.get("hint"))
            .and_then(Value::as_str)
            .map(|h| format!(" (sugerencia: {})", sanitize_text(h)))
            .unwrap_or_default();
        bail!(
            "Error remoto ({}) en '{}': {}{}",
            err.code,
            method,
            sanitize_text(&err.message),
            hint_suffix
        );
    }

    Ok(resp.result.unwrap_or(Value::Null))
}
