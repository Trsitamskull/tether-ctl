use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Mutex, oneshot};
use tracing::{info, warn};

use crate::cloud::{CloudStateStore, build_vultr_provider, cloud_destroy_with_provider};
use crate::config::{AgentConfig, Config};
use crate::health::{check_health, sanitize_text};
use crate::report::{build_report, render_markdown};
use crate::rpc::{
    ERR_FORBIDDEN, ERR_INVALID_PARAMS, ERR_METHOD_NOT_FOUND, ERR_OP_FAILED, ERR_UNAUTHORIZED,
    HelloParams, MAX_RPC_LINE_BYTES, PROTOCOL_VERSION, RpcRequest, RpcResponse,
    constant_time_token_eq, decode_request, encode_frame, resolve_agent_token,
};
use crate::ssh::run_control_reverse_tunnel;
use crate::supervisor::{
    BackoffSchedule, StateStore, is_pid_alive, load_or_default_state, read_recent_log_lines,
    resolve_base_data_dir, spawn_detached_supervisor, stop_profile_tunnel,
};

/// Persistent runtime state written to `state/agent.json` for local TUI inspection.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentRuntimeState {
    pub name: String,
    pub listen: String,
    pub control_port: u16,
    pub ssh_host: String,
    pub connected: bool,
    pub pid: Option<u32>,
    pub last_error: Option<String>,
    pub updated_at: DateTime<Utc>,
}

/// Atomic state store for `state/agent.json` with `0600` permissions on Unix.
#[derive(Debug, Clone)]
pub struct AgentStateStore {
    dir: PathBuf,
}

impl AgentStateStore {
    pub fn default_store() -> Self {
        let base = if std::env::var("TETHER_STATE_DIR")
            .ok()
            .is_some_and(|v| !v.trim().is_empty())
        {
            resolve_base_data_dir()
        } else {
            resolve_base_data_dir().join("state")
        };
        Self { dir: base }
    }

    fn path(&self) -> PathBuf {
        self.dir.join("agent.json")
    }

    pub fn save_state(&self, state: &AgentRuntimeState) -> Result<()> {
        fs::create_dir_all(&self.dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&self.dir, fs::Permissions::from_mode(0o700));
        }
        let target = self.path();
        let tmp = target.with_extension("json.tmp");
        fs::write(&tmp, serde_json::to_string_pretty(state)?)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600))?;
        }
        #[cfg(windows)]
        if target.exists() {
            let _ = fs::remove_file(&target);
        }
        fs::rename(&tmp, &target)?;
        Ok(())
    }

    pub fn load_state(&self) -> Option<AgentRuntimeState> {
        let raw = fs::read_to_string(self.path()).ok()?;
        let mut parsed: AgentRuntimeState = serde_json::from_str(&raw).ok()?;
        if parsed.connected && !parsed.pid.is_some_and(is_pid_alive) {
            parsed.connected = false;
        }
        Some(parsed)
    }
}

#[derive(Clone)]
pub struct AgentContext {
    pub config_path: PathBuf,
    pub cfg: Arc<Mutex<Config>>,
    pub agent_cfg: AgentConfig,
    pub token: String,
}

/// Run the local endpoint control agent daemon:
/// 1. Serves authenticated line-delimited JSON-RPC 2.0 on `[agent].listen`.
/// 2. Maintains an independent SSH reverse tunnel `-R 127.0.0.1:<control_port>:127.0.0.1:<listen_port>` to the VPS.
/// 3. Supervises configured data profiles as detached child supervisors controllable via RPC.
pub async fn run_agent(config_path: &Path, cfg: Config) -> Result<()> {
    let agent_cfg = cfg.require_agent()?.clone();
    agent_cfg.validate()?;
    let token = resolve_agent_token(&agent_cfg.token_env)?;
    let abs_config = fs::canonicalize(config_path).unwrap_or_else(|_| config_path.to_path_buf());

    let listener = TcpListener::bind(&agent_cfg.listen)
        .await
        .with_context(|| format!("No se pudo enlazar el agente JSON-RPC en {}", agent_cfg.listen))?;

    let state_store = AgentStateStore::default_store();
    let mut agent_state = AgentRuntimeState {
        name: agent_cfg.effective_name(),
        listen: agent_cfg.listen.clone(),
        control_port: agent_cfg.control_port,
        ssh_host: agent_cfg.ssh_host.clone(),
        connected: false,
        pid: Some(std::process::id()),
        last_error: None,
        updated_at: Utc::now(),
    };
    let _ = state_store.save_state(&agent_state);

    info!(
        name = %agent_state.name,
        listen = %agent_cfg.listen,
        control_port = agent_cfg.control_port,
        profiles = ?agent_cfg.profiles,
        "Agente de control tetherctl iniciado"
    );

    // Start configured data profiles as supervised children on startup (non-fatal if cloud host not ready yet).
    for profile_name in &agent_cfg.profiles {
        if cfg.profiles.contains_key(profile_name)
            && let Err(e) = spawn_detached_supervisor(&abs_config, profile_name)
        {
            warn!(
                profile = %profile_name,
                error = %sanitize_text(&e.to_string()),
                "No se pudo auto-iniciar perfil en arranque del agente"
            );
        }
    }

    let ctx = AgentContext {
        config_path: abs_config,
        cfg: Arc::new(Mutex::new(cfg)),
        agent_cfg: agent_cfg.clone(),
        token,
    };

    // Spawn independent control-channel SSH reverse tunnel supervisor.
    let ctrl_ctx = ctx.clone();
    tokio::spawn(async move {
        run_control_channel_loop(ctrl_ctx).await;
    });

    let shutdown = agent_shutdown_signal();
    tokio::pin!(shutdown);

    loop {
        tokio::select! {
            _ = &mut shutdown => {
                info!("Señal de cierre recibida en agente de control");
                agent_state.connected = false;
                agent_state.updated_at = Utc::now();
                let _ = state_store.save_state(&agent_state);
                set_profiles_control_connected(&agent_cfg.profiles, false);
                return Ok(());
            }
            accepted = listener.accept() => {
                match accepted {
                    Ok((stream, _peer)) => {
                        let conn_ctx = ctx.clone();
                        tokio::spawn(async move {
                            if let Err(e) = handle_rpc_connection(stream, conn_ctx).await {
                                warn!(error = %sanitize_text(&e.to_string()), "Conexión JSON-RPC finalizada");
                            }
                        });
                    }
                    Err(e) => {
                        warn!(error = %sanitize_text(&e.to_string()), "Error aceptando conexión RPC");
                    }
                }
            }
        }
    }
}

async fn run_control_channel_loop(ctx: AgentContext) {
    let store = AgentStateStore::default_store();
    let mut backoff = BackoffSchedule::new();
    let listen_port = ctx.agent_cfg.listen_port().unwrap_or(9010);
    let local_listen = format!("127.0.0.1:{listen_port}");

    loop {
        let resolved_host = resolve_agent_ssh_host(&ctx).await;
        let identity = ctx.agent_cfg.expanded_identity_file().ok().flatten();
        let known_hosts = ctx
            .agent_cfg
            .expanded_known_hosts()
            .unwrap_or_else(|_| PathBuf::from("~/.ssh/known_hosts"));

        let mut st = AgentRuntimeState {
            name: ctx.agent_cfg.effective_name(),
            listen: ctx.agent_cfg.listen.clone(),
            control_port: ctx.agent_cfg.control_port,
            ssh_host: resolved_host.clone().unwrap_or_else(|| ctx.agent_cfg.ssh_host.clone()),
            connected: false,
            pid: Some(std::process::id()),
            last_error: None,
            updated_at: Utc::now(),
        };

        let Some(host) = resolved_host else {
            st.last_error = Some("Esperando IP cloud para canal de control (ssh_host='auto')".to_string());
            let _ = store.save_state(&st);
            set_profiles_control_connected(&ctx.agent_cfg.profiles, false);
            tokio::time::sleep(backoff.next_delay()).await;
            continue;
        };

        let (ready_tx, ready_rx) = oneshot::channel();
        let store_clone = store.clone();
        let profiles_clone = ctx.agent_cfg.profiles.clone();
        let mut st_ready = st.clone();
        tokio::spawn(async move {
            if ready_rx.await.is_ok() {
                st_ready.connected = true;
                st_ready.last_error = None;
                st_ready.updated_at = Utc::now();
                let _ = store_clone.save_state(&st_ready);
                set_profiles_control_connected(&profiles_clone, true);
            }
        });

        let started = std::time::Instant::now();
        let res = run_control_reverse_tunnel(
            &host,
            ctx.agent_cfg.ssh_port,
            &ctx.agent_cfg.ssh_user,
            identity.as_deref(),
            &known_hosts,
            ctx.agent_cfg.control_port,
            &local_listen,
            Some(ready_tx),
        )
        .await;

        if started.elapsed() >= Duration::from_secs(60) {
            backoff.reset();
        }

        st.connected = false;
        st.updated_at = Utc::now();
        if let Err(e) = res {
            let msg = sanitize_text(&e.to_string());
            warn!(error = %msg, "Canal de control SSH desconectado; reconectando");
            st.last_error = Some(msg);
        }
        let _ = store.save_state(&st);
        set_profiles_control_connected(&ctx.agent_cfg.profiles, false);

        tokio::time::sleep(backoff.next_delay()).await;
    }
}

async fn resolve_agent_ssh_host(ctx: &AgentContext) -> Option<String> {
    if !ctx.agent_cfg.ssh_host.trim().eq_ignore_ascii_case("auto") {
        return Some(ctx.agent_cfg.ssh_host.clone());
    }
    let cloud_store = CloudStateStore::default_store();
    for p in &ctx.agent_cfg.profiles {
        if let Some(cs) = cloud_store.load_state(p)
            && !cs.ip.trim().is_empty()
            && cs.ip != "0.0.0.0"
        {
            return Some(cs.ip);
        }
    }
    for cs in cloud_store.list_all_states() {
        if !cs.ip.trim().is_empty() && cs.ip != "0.0.0.0" {
            return Some(cs.ip);
        }
    }
    None
}

fn set_profiles_control_connected(profiles: &[String], connected: bool) {
    let store = StateStore::default_store();
    for p in profiles {
        if let Some(mut st) = store.load_state(p) {
            st.control_channel_connected = connected;
            st.updated_at = Utc::now();
            let _ = store.save_state(&st);
        }
    }
}

/// Handle a single authenticated JSON-RPC TCP connection.
pub async fn handle_rpc_connection(stream: TcpStream, ctx: AgentContext) -> Result<()> {
    let (read_half, mut write_half) = stream.into_split();
    let mut reader = BufReader::new(read_half);
    let mut authenticated = false;
    let mut line = String::new();

    loop {
        line.clear();
        let n = reader.read_line(&mut line).await?;
        if n == 0 {
            return Ok(());
        }
        if line.len() > MAX_RPC_LINE_BYTES {
            let resp = RpcResponse::err(Value::Null, ERR_INVALID_PARAMS, "Trama demasiado grande");
            let _ = write_half.write_all(&encode_frame(&resp)?).await;
            return Ok(());
        }

        let req = match decode_request(&line) {
            Ok(r) => r,
            Err(err_resp) => {
                write_half
                    .write_all(&encode_frame(err_resp.as_ref())?)
                    .await?;
                if !authenticated {
                    return Ok(());
                }
                continue;
            }
        };

        if !authenticated {
            if req.method != "hello" {
                let resp = RpcResponse::err(
                    req.id,
                    ERR_UNAUTHORIZED,
                    "Handshake 'hello' con token válido requerido como primer mensaje",
                );
                write_half.write_all(&encode_frame(&resp)?).await?;
                return Ok(());
            }
            let resp = match verify_hello(&req, &ctx.token) {
                Ok(()) => {
                    authenticated = true;
                    RpcResponse::ok(
                        req.id,
                        serde_json::json!({
                            "protocol_version": PROTOCOL_VERSION,
                            "agent": ctx.agent_cfg.effective_name(),
                            "allow_remote_destroy": ctx.agent_cfg.allow_remote_destroy
                        }),
                    )
                }
                Err(err_resp) => {
                    write_half
                        .write_all(&encode_frame(err_resp.as_ref())?)
                        .await?;
                    return Ok(());
                }
            };
            write_half.write_all(&encode_frame(&resp)?).await?;
            continue;
        }

        let resp = dispatch_rpc_method(req, &ctx).await;
        write_half.write_all(&encode_frame(&resp)?).await?;
    }
}

fn verify_hello(
    req: &RpcRequest,
    expected_token: &str,
) -> std::result::Result<(), Box<RpcResponse>> {
    let params: HelloParams = serde_json::from_value(req.params.clone()).map_err(|e| {
        Box::new(RpcResponse::err(
            req.id.clone(),
            ERR_INVALID_PARAMS,
            format!("Parámetros inválidos en hello: {e}"),
        ))
    })?;
    if params.protocol_version != PROTOCOL_VERSION {
        return Err(Box::new(RpcResponse::err(
            req.id.clone(),
            ERR_INVALID_PARAMS,
            format!(
                "Versión de protocolo '{}' no soportada (se esperaba '{}')",
                params.protocol_version, PROTOCOL_VERSION
            ),
        )));
    }
    if !constant_time_token_eq(expected_token, &params.token) {
        return Err(Box::new(RpcResponse::err(
            req.id.clone(),
            ERR_UNAUTHORIZED,
            "Token de autenticación inválido",
        )));
    }
    Ok(())
}

async fn dispatch_rpc_method(req: RpcRequest, ctx: &AgentContext) -> RpcResponse {
    let id = req.id.clone();
    match req.method.as_str() {
        "hello" => RpcResponse::ok(
            id,
            serde_json::json!({
                "protocol_version": PROTOCOL_VERSION,
                "agent": ctx.agent_cfg.effective_name()
            }),
        ),
        "status" => handle_status(id, &req.params, ctx).await,
        "start" => handle_start(id, &req.params, ctx).await,
        "stop" => handle_stop(id, &req.params, ctx).await,
        "health" => handle_health(id, &req.params, ctx).await,
        "logs" => handle_logs(id, &req.params),
        "report" => handle_report(id, &req.params, ctx).await,
        "set_host" => handle_set_host(id, &req.params, ctx).await,
        "destroy_cloud" => handle_destroy_cloud(id, &req.params, ctx).await,
        other => RpcResponse::err(
            id,
            ERR_METHOD_NOT_FOUND,
            format!("Método JSON-RPC desconocido: {other}"),
        ),
    }
}

fn extract_profile_param(params: &Value, ctx: &AgentContext) -> Option<String> {
    params
        .get("profile")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .or_else(|| ctx.agent_cfg.profiles.first().cloned())
}

async fn handle_status(id: Value, params: &Value, ctx: &AgentContext) -> RpcResponse {
    let cfg = ctx.cfg.lock().await.clone();
    let filter = params
        .get("profile")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let tunnel_store = StateStore::default_store();
    let cloud_store = CloudStateStore::default_store();
    let agent_state = AgentStateStore::default_store().load_state();

    let mut profiles_out = Vec::new();
    for (name, prof) in &cfg.profiles {
        if let Some(f) = filter
            && f != name
        {
            continue;
        }
        if filter.is_none()
            && !ctx.agent_cfg.profiles.is_empty()
            && !ctx.agent_cfg.profiles.contains(name)
        {
            continue;
        }
        let runtime = load_or_default_state(&tunnel_store, name, prof);
        let cloud = cloud_store.load_state(name);
        profiles_out.push(serde_json::json!({
            "profile": name,
            "runtime": runtime,
            "cloud": cloud,
        }));
    }

    RpcResponse::ok(
        id,
        serde_json::json!({
            "agent": agent_state,
            "profiles": profiles_out,
        }),
    )
}

async fn handle_start(id: Value, params: &Value, ctx: &AgentContext) -> RpcResponse {
    let Some(profile_name) = extract_profile_param(params, ctx) else {
        return RpcResponse::err(id, ERR_INVALID_PARAMS, "Falta parámetro 'profile'");
    };
    {
        let cfg = ctx.cfg.lock().await;
        if !cfg.profiles.contains_key(&profile_name) {
            return RpcResponse::err(
                id,
                ERR_INVALID_PARAMS,
                format!("Perfil '{profile_name}' no existe"),
            );
        }
    }
    match spawn_detached_supervisor(&ctx.config_path, &profile_name) {
        Ok(pid) => RpcResponse::ok(
            id,
            serde_json::json!({
                "profile": profile_name,
                "supervisor_pid": pid,
                "started": true
            }),
        ),
        Err(e) => RpcResponse::err(id, ERR_OP_FAILED, sanitize_text(&e.to_string())),
    }
}

async fn handle_stop(id: Value, params: &Value, ctx: &AgentContext) -> RpcResponse {
    let Some(profile_name) = extract_profile_param(params, ctx) else {
        return RpcResponse::err(id, ERR_INVALID_PARAMS, "Falta parámetro 'profile'");
    };
    match stop_profile_tunnel(&profile_name) {
        Ok(stopped) => RpcResponse::ok(
            id,
            serde_json::json!({
                "profile": profile_name,
                "stopped": stopped
            }),
        ),
        Err(e) => RpcResponse::err(id, ERR_OP_FAILED, sanitize_text(&e.to_string())),
    }
}

async fn handle_health(id: Value, params: &Value, ctx: &AgentContext) -> RpcResponse {
    let Some(profile_name) = extract_profile_param(params, ctx) else {
        return RpcResponse::err(id, ERR_INVALID_PARAMS, "Falta parámetro 'profile'");
    };
    let url = {
        let cfg = ctx.cfg.lock().await;
        let Some(prof) = cfg.profiles.get(&profile_name) else {
            return RpcResponse::err(
                id,
                ERR_INVALID_PARAMS,
                format!("Perfil '{profile_name}' no existe"),
            );
        };
        prof.effective_health_url()
    };
    let res = check_health(&url, Duration::from_secs(8)).await;
    RpcResponse::ok(id, serde_json::to_value(res).unwrap_or(Value::Null))
}

fn handle_logs(id: Value, params: &Value) -> RpcResponse {
    let tail = params
        .get("tail")
        .and_then(Value::as_u64)
        .unwrap_or(50)
        .clamp(1, 500) as usize;
    let lines = read_recent_log_lines(tail);
    RpcResponse::ok(id, serde_json::json!({ "lines": lines }))
}

async fn handle_report(id: Value, params: &Value, ctx: &AgentContext) -> RpcResponse {
    let Some(profile_name) = extract_profile_param(params, ctx) else {
        return RpcResponse::err(id, ERR_INVALID_PARAMS, "Falta parámetro 'profile'");
    };
    let pru_id = params.get("pru_id").and_then(Value::as_str);
    let no_probe = params
        .get("no_probe")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let prof = {
        let cfg = ctx.cfg.lock().await;
        let Some(p) = cfg.profiles.get(&profile_name).cloned() else {
            return RpcResponse::err(
                id,
                ERR_INVALID_PARAMS,
                format!("Perfil '{profile_name}' no existe"),
            );
        };
        p
    };

    let runtime = load_or_default_state(&StateStore::default_store(), &profile_name, &prof);
    let cloud = CloudStateStore::default_store().load_state(&profile_name);
    let fresh = if no_probe {
        None
    } else {
        Some(check_health(&prof.effective_health_url(), Duration::from_secs(8)).await)
    };
    let report = build_report(
        &profile_name,
        &prof,
        &runtime,
        cloud.as_ref(),
        fresh,
        pru_id,
    );
    let markdown = render_markdown(&report);
    RpcResponse::ok(
        id,
        serde_json::json!({
            "report": report,
            "markdown": markdown
        }),
    )
}

async fn handle_set_host(id: Value, params: &Value, ctx: &AgentContext) -> RpcResponse {
    let Some(new_host) = params
        .get("host")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return RpcResponse::err(id, ERR_INVALID_PARAMS, "Falta parámetro 'host' no vacío");
    };
    let new_port = params
        .get("port")
        .and_then(Value::as_u64)
        .and_then(|p| u16::try_from(p).ok())
        .filter(|&p| p > 0);
    let target_profile = extract_profile_param(params, ctx);

    let mut cfg = ctx.cfg.lock().await;
    if let Some(ref pname) = target_profile {
        if let Some(prof) = cfg.profiles.get_mut(pname) {
            prof.ssh_host = new_host.to_string();
            if let Some(port) = new_port {
                prof.ssh_port = port;
            }
        } else {
            return RpcResponse::err(
                id,
                ERR_INVALID_PARAMS,
                format!("Perfil '{pname}' no existe"),
            );
        }
    }
    if let Some(ref mut ag) = cfg.agent {
        ag.ssh_host = new_host.to_string();
        if let Some(port) = new_port {
            ag.ssh_port = port;
        }
    }

    if let Err(e) = cfg.save(&ctx.config_path) {
        return RpcResponse::err(id, ERR_OP_FAILED, sanitize_text(&e.to_string()));
    }
    RpcResponse::ok(
        id,
        serde_json::json!({
            "updated": true,
            "profile": target_profile,
            "ssh_host": new_host,
            "ssh_port": new_port
        }),
    )
}

async fn handle_destroy_cloud(id: Value, params: &Value, ctx: &AgentContext) -> RpcResponse {
    if !ctx.agent_cfg.allow_remote_destroy {
        return RpcResponse::err(
            id,
            ERR_FORBIDDEN,
            "Destrucción remota deshabilitada (configura allow_remote_destroy = true en [agent])",
        );
    }
    let Some(profile_name) = extract_profile_param(params, ctx) else {
        return RpcResponse::err(id, ERR_INVALID_PARAMS, "Falta parámetro 'profile'");
    };
    let cloud_cfg = {
        let cfg = ctx.cfg.lock().await;
        match cfg.require_cloud() {
            Ok(c) => c.clone(),
            Err(e) => return RpcResponse::err(id, ERR_OP_FAILED, sanitize_text(&e.to_string())),
        }
    };
    let provider = match build_vultr_provider(&cloud_cfg) {
        Ok(p) => p,
        Err(e) => return RpcResponse::err(id, ERR_OP_FAILED, sanitize_text(&e.to_string())),
    };

    match cloud_destroy_with_provider(&provider, &profile_name, true, None).await {
        Ok(()) => RpcResponse::ok(
            id,
            serde_json::json!({
                "profile": profile_name,
                "destroyed": true
            }),
        ),
        Err(e) => RpcResponse::err(id, ERR_OP_FAILED, sanitize_text(&e.to_string())),
    }
}

async fn agent_shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut sigterm = signal(SignalKind::terminate()).ok();
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = async {
                if let Some(ref mut s) = sigterm {
                    s.recv().await;
                } else {
                    std::future::pending::<()>().await;
                }
            } => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{ProfileConfig, SshBackend, TunnelMode};
    use crate::rpc::decode_response;

    fn test_agent_ctx(allow_remote_destroy: bool) -> AgentContext {
        let mut cfg = Config {
            cloud: None,
            agent: Some(AgentConfig {
                listen: "127.0.0.1:0".to_string(),
                control_port: 9010,
                token_env: "TETHER_AGENT_TOKEN".to_string(),
                ssh_host: "203.0.113.10".to_string(),
                ssh_port: 22,
                ssh_user: "root".to_string(),
                identity_file: None,
                known_hosts_file: None,
                profiles: vec!["lab-http".to_string()],
                allow_remote_destroy,
                name: Some("endpoint-test".to_string()),
            }),
            endpoints: Default::default(),
            remote_endpoints: Default::default(),
            profiles: Default::default(),
        };
        cfg.profiles.insert(
            "lab-http".to_string(),
            ProfileConfig {
                mode: TunnelMode::Local,
                ssh_host: "203.0.113.10".to_string(),
                ssh_port: 22,
                tunnel_port: None,
                tunnel_ports: vec![],
                ssh_user: "root".to_string(),
                identity_file: None,
                local_bind: "127.0.0.1:8080".to_string(),
                remote_bind: "127.0.0.1:9000".to_string(),
                health_url: None,
                check_interval_secs: 20,
                max_failures: 3,
                backend: SshBackend::Russh,
                known_hosts_file: None,
                cloud_ttl_hours: 0,
                auto_destroy_on_stop: false,
                label_prefix: "tether".to_string(),
                cloud_region: None,
                cloud_plan: None,
                cloud_os: None,
                duckdns_domain: None,
                remote_agent: None,
                max_cost_usd: None,
                keepalive_jitter_secs: 0,
                proxy_command: None,
            },
        );
        let agent_cfg = cfg.agent.clone().unwrap();
        AgentContext {
            config_path: PathBuf::from("/tmp/nonexistent-tether.toml"),
            cfg: Arc::new(Mutex::new(cfg)),
            agent_cfg,
            token: "secret-agent-token".to_string(),
        }
    }

    async fn rpc_roundtrip(
        reader: &mut BufReader<tokio::net::tcp::OwnedReadHalf>,
        writer: &mut tokio::net::tcp::OwnedWriteHalf,
        req: RpcRequest,
    ) -> RpcResponse {
        writer.write_all(&encode_frame(&req).unwrap()).await.unwrap();
        let mut line = String::new();
        reader.read_line(&mut line).await.unwrap();
        decode_response(&line).unwrap()
    }

    #[tokio::test]
    async fn rpc_server_enforces_token_auth_and_remote_destroy_policy() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let ctx = test_agent_ctx(false);

        tokio::spawn(async move {
            loop {
                let Ok((sock, _)) = listener.accept().await else {
                    break;
                };
                let c = ctx.clone();
                tokio::spawn(async move {
                    let _ = handle_rpc_connection(sock, c).await;
                });
            }
        });

        // 1. Unauthenticated call before hello -> ERR_UNAUTHORIZED
        let stream1 = TcpStream::connect(addr).await.unwrap();
        let (r1, mut w1) = stream1.into_split();
        let mut r1 = BufReader::new(r1);
        let resp1 = rpc_roundtrip(
            &mut r1,
            &mut w1,
            RpcRequest::new(1, "status", serde_json::json!({})),
        )
        .await;
        assert_eq!(resp1.error.unwrap().code, ERR_UNAUTHORIZED);

        // 2. Wrong token in hello -> ERR_UNAUTHORIZED
        let stream2 = TcpStream::connect(addr).await.unwrap();
        let (r2, mut w2) = stream2.into_split();
        let mut r2 = BufReader::new(r2);
        let resp2 = rpc_roundtrip(
            &mut r2,
            &mut w2,
            RpcRequest::new(
                1,
                "hello",
                serde_json::json!({"protocol_version": PROTOCOL_VERSION, "token": "wrong"}),
            ),
        )
        .await;
        assert_eq!(resp2.error.unwrap().code, ERR_UNAUTHORIZED);

        // 3. Valid token -> status succeeds, destroy_cloud returns ERR_FORBIDDEN
        let stream3 = TcpStream::connect(addr).await.unwrap();
        let (r3, mut w3) = stream3.into_split();
        let mut r3 = BufReader::new(r3);
        let hello_ok = rpc_roundtrip(
            &mut r3,
            &mut w3,
            RpcRequest::new(
                1,
                "hello",
                serde_json::json!({
                    "protocol_version": PROTOCOL_VERSION,
                    "token": "secret-agent-token"
                }),
            ),
        )
        .await;
        assert!(hello_ok.error.is_none());

        let status_ok = rpc_roundtrip(
            &mut r3,
            &mut w3,
            RpcRequest::new(2, "status", serde_json::json!({})),
        )
        .await;
        assert!(status_ok.error.is_none());
        assert_eq!(status_ok.result.unwrap()["profiles"][0]["profile"], "lab-http");

        let destroy_denied = rpc_roundtrip(
            &mut r3,
            &mut w3,
            RpcRequest::new(3, "destroy_cloud", serde_json::json!({"profile": "lab-http"})),
        )
        .await;
        assert_eq!(destroy_denied.error.unwrap().code, ERR_FORBIDDEN);
    }
}
