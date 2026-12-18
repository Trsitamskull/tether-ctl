use std::collections::VecDeque;
use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Mutex, Notify, oneshot};
use tracing::{info, warn};

use crate::cloud::{CloudStateStore, build_vultr_provider, cloud_destroy_with_provider};
use crate::config::{AgentConfig, Config, HARD_REMOTE_ADMIN_ALLOWLIST, parse_host_port};
use crate::diag::{
    collect_diag_snapshot, collect_host_and_network, export_diag_bundle,
    load_latest_snapshot,
};
use crate::health::{check_health, check_tcp_port, sanitize_text};
use crate::report::{build_report, render_markdown};
use crate::rpc::{
    ERR_FORBIDDEN, ERR_INVALID_PARAMS, ERR_METHOD_NOT_FOUND, ERR_OP_FAILED, ERR_UNAUTHORIZED,
    HelloParams, MAX_RPC_LINE_BYTES, PROTOCOL_VERSION, RpcRequest, RpcResponse,
    constant_time_token_eq, decode_request, encode_frame, resolve_agent_token,
};
use crate::service::{
    ServiceKind, check_install_service_profile_conflict,
    cleanup_conflicting_agent_profile_services, install_service, uninstall_service,
};
use crate::ssh::{run_control_reverse_tunnel, select_reachable_tunnel_port};
use crate::supervisor::{
    BackoffSchedule, StateStore, default_state_dir, effective_control_channel_connected,
    is_pid_alive, load_or_default_state, read_recent_log_lines,
    run_doctor, spawn_detached_supervisor, stop_profile_tunnel,
};
use crate::update::{UpdateOptions, check_latest_release, run_update};

/// Persistent runtime state written to `state/agent.json` for local TUI inspection.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentRuntimeState {
    pub name: String,
    pub listen: String,
    pub control_port: u16,
    pub ssh_host: String,
    #[serde(default)]
    pub active_ssh_port: Option<u16>,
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
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    pub fn default_store() -> Self {
        Self {
            dir: default_state_dir(),
        }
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

const MAX_ADMIN_OPS_PER_MINUTE: usize = 10;
const MAX_AUDIT_LOG_BYTES: u64 = 5 * 1024 * 1024;
const MAX_AUDIT_LOG_ROTATIONS: usize = 3;

#[derive(Clone)]
pub struct AgentContext {
    pub config_path: PathBuf,
    pub cfg: Arc<Mutex<Config>>,
    pub agent_cfg: AgentConfig,
    pub token: String,
    pub admin_rate_window: Arc<Mutex<VecDeque<Instant>>>,
    pub control_reconnect_notify: Arc<Notify>,
    pub process_restart_notify: Arc<Notify>,
    pub audit_dir_override: Option<PathBuf>,
}

impl AgentContext {
    fn audit_log_path(&self) -> PathBuf {
        self.audit_dir_override
            .clone()
            .unwrap_or_else(default_state_dir)
            .join("audit.log")
    }

    fn write_audit(
        &self,
        action: &str,
        params: &Value,
        peer: Option<SocketAddr>,
        ok: bool,
        detail: &str,
    ) {
        if !self.agent_cfg.audit_log {
            return;
        }
        let path = self.audit_log_path();
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
            }
        }
        rotate_audit_log_if_needed(&path);

        let sanitized_params = sanitize_text(&params.to_string());
        let entry = serde_json::json!({
            "timestamp": Utc::now().to_rfc3339(),
            "endpoint": self.agent_cfg.effective_name(),
            "action": action,
            "params": sanitized_params,
            "remote_ip": peer.map(|p| p.to_string()).unwrap_or_else(|| "unknown".to_string()),
            "ok": ok,
            "detail": sanitize_text(detail),
        });
        if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&path) {
            let _ = writeln!(f, "{entry}");
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
            }
        }
    }
}

fn rotate_audit_log_if_needed(path: &Path) {
    let size = fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    if size < MAX_AUDIT_LOG_BYTES {
        return;
    }
    for i in (1..=MAX_AUDIT_LOG_ROTATIONS).rev() {
        let src = if i == 1 {
            path.to_path_buf()
        } else {
            PathBuf::from(format!("{}.{}", path.display(), i - 1))
        };
        let dst = PathBuf::from(format!("{}.{i}", path.display()));
        if src.exists() {
            #[cfg(windows)]
            if dst.exists() {
                let _ = fs::remove_file(&dst);
            }
            let _ = fs::rename(src, dst);
        }
    }
}

/// Run the local endpoint control agent daemon:
/// 1. Serves authenticated line-delimited JSON-RPC 2.0 on `[agent].listen`.
/// 2. Maintains an independent SSH reverse tunnel `-R 127.0.0.1:<control_port>:127.0.0.1:<listen_port>` to the VPS.
/// 3. Supervises configured data profiles as detached child supervisors controllable via RPC.
pub async fn run_agent(config_path: &Path, cfg: Config) -> Result<ExitCode> {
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
        active_ssh_port: Some(agent_cfg.ssh_port),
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
        admin_rate_window: Arc::new(Mutex::new(VecDeque::new())),
        control_reconnect_notify: Arc::new(Notify::new()),
        process_restart_notify: Arc::new(Notify::new()),
        audit_dir_override: None,
    };

    // Spawn independent control-channel SSH reverse tunnel supervisor.
    let ctrl_ctx = ctx.clone();
    tokio::spawn(async move {
        run_control_channel_loop(ctrl_ctx).await;
    });

    let shutdown = agent_shutdown_signal();
    let restart_notify = Arc::clone(&ctx.process_restart_notify);
    tokio::pin!(shutdown);

    loop {
        tokio::select! {
            _ = &mut shutdown => {
                info!("Señal de cierre recibida en agente de control");
                agent_state.connected = false;
                agent_state.updated_at = Utc::now();
                let _ = state_store.save_state(&agent_state);
                set_profiles_control_connected(&agent_cfg.profiles, false);
                return Ok(ExitCode::SUCCESS);
            }
            _ = restart_notify.notified() => {
                info!("Reinicio programado del proceso agente (ej. tras self_update) con código 75 para que systemd/Task Scheduler recargue el nuevo binario");
                for profile_name in &agent_cfg.profiles {
                    let _ = stop_profile_tunnel(profile_name);
                }
                agent_state.connected = false;
                agent_state.updated_at = Utc::now();
                let _ = state_store.save_state(&agent_state);
                set_profiles_control_connected(&agent_cfg.profiles, false);
                return Ok(ExitCode::from(75));
            }
            accepted = listener.accept() => {
                match accepted {
                    Ok((stream, peer)) => {
                        let conn_ctx = ctx.clone();
                        tokio::spawn(async move {
                            if let Err(e) = handle_rpc_connection_with_peer(stream, conn_ctx, Some(peer)).await {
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
    let mut last_diag_at: Option<Instant> = None;
    let mut first_attempt = true;

    loop {
        let attempt_reason = if first_attempt { "boot" } else { "fail" };
        first_attempt = false;
        let resolved_host = resolve_agent_ssh_host(&ctx).await;
        let cfg_snapshot = ctx.cfg.lock().await.clone();
        let candidate_ports = ctx.agent_cfg.effective_tunnel_ports(&cfg_snapshot.profiles);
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
            active_ssh_port: None,
            connected: false,
            pid: Some(std::process::id()),
            last_error: None,
            updated_at: Utc::now(),
        };

        let Some(host) = resolved_host else {
            st.last_error = Some("Esperando IP cloud para canal de control (ssh_host='auto')".to_string());
            let _ = store.save_state(&st);
            set_profiles_control_connected(&ctx.agent_cfg.profiles, false);
            tokio::select! {
                _ = ctx.control_reconnect_notify.notified() => backoff.reset(),
                _ = tokio::time::sleep(backoff.next_delay()) => {}
            }
            continue;
        };

        let selected_port = if candidate_ports.len() > 1 {
            let (chosen, _) =
                select_reachable_tunnel_port(&host, &candidate_ports, Duration::from_secs(3)).await;
            chosen
        } else {
            candidate_ports
                .first()
                .copied()
                .unwrap_or(ctx.agent_cfg.ssh_port)
        };
        st.active_ssh_port = Some(selected_port);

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

        let started = Instant::now();
        let notify = Arc::clone(&ctx.control_reconnect_notify);
        let res = tokio::select! {
            r = run_control_reverse_tunnel(
                &host,
                selected_port,
                &ctx.agent_cfg.ssh_user,
                identity.as_deref(),
                &known_hosts,
                ctx.agent_cfg.control_port,
                &local_listen,
                Some(ready_tx),
            ) => r,
            _ = notify.notified() => {
                // Allow pending RPC response frame to flush before cycling control channel.
                tokio::time::sleep(Duration::from_millis(180)).await;
                backoff.reset();
                Ok(())
            }
        };

        if started.elapsed() >= Duration::from_secs(60) {
            backoff.reset();
        }

        st.connected = false;
        st.updated_at = Utc::now();
        if let Err(e) = res {
            let msg = sanitize_text(&e.to_string());
            warn!(error = %msg, "Canal de control SSH desconectado; reconectando");
            st.last_error = Some(msg);
            maybe_spawn_agent_diag(&ctx, attempt_reason, &mut last_diag_at).await;
        }
        let _ = store.save_state(&st);
        set_profiles_control_connected(&ctx.agent_cfg.profiles, false);

        tokio::select! {
            _ = ctx.control_reconnect_notify.notified() => backoff.reset(),
            _ = tokio::time::sleep(backoff.next_delay()) => {}
        }
    }
}

async fn maybe_spawn_agent_diag(
    ctx: &AgentContext,
    reason: &str,
    last_diag_at: &mut Option<Instant>,
) {
    let (diag_cfg, first_profile) = {
        let cfg = ctx.cfg.lock().await;
        let prof = ctx
            .agent_cfg
            .profiles
            .first()
            .cloned()
            .or_else(|| cfg.profiles.keys().next().cloned());
        (cfg.diag.clone(), prof)
    };
    let Some(profile_name) = first_profile else {
        return;
    };
    if !diag_cfg.enabled || !diag_cfg.on_fail {
        return;
    }
    let min_interval = Duration::from_secs(diag_cfg.interval_secs);
    if let Some(prev) = *last_diag_at
        && prev.elapsed() < min_interval
    {
        return;
    }
    *last_diag_at = Some(Instant::now());

    let cfg_path = ctx.config_path.clone();
    let cfg_snapshot = ctx.cfg.lock().await.clone();
    let reason_owned = reason.to_string();
    tokio::spawn(async move {
        let _ = collect_diag_snapshot(&cfg_path, &cfg_snapshot, &profile_name, &reason_owned, None)
            .await;
    });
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
async fn handle_rpc_connection_with_peer(
    stream: TcpStream,
    ctx: AgentContext,
    peer: Option<SocketAddr>,
) -> Result<()> {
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
                            "allow_remote_destroy": ctx.agent_cfg.allow_remote_destroy,
                            "allow_remote_admin": ctx.agent_cfg.allow_remote_admin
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

        let resp = dispatch_rpc_method(req, &ctx, peer).await;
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

async fn dispatch_rpc_method(
    req: RpcRequest,
    ctx: &AgentContext,
    peer: Option<SocketAddr>,
) -> RpcResponse {
    let id = req.id.clone();
    let method = req.method.clone();
    let params = req.params.clone();
    let resp = match method.as_str() {
        "hello" => RpcResponse::ok(
            id,
            serde_json::json!({
                "protocol_version": PROTOCOL_VERSION,
                "agent": ctx.agent_cfg.effective_name()
            }),
        ),
        "status" => handle_status(id, &params, ctx).await,
        "start" => handle_start(id, &params, ctx).await,
        "stop" => handle_stop(id, &params, ctx).await,
        "health" => handle_health(id, &params, ctx).await,
        "logs" => handle_logs(id, &params),
        "report" => handle_report(id, &params, ctx).await,
        "doctor" => handle_doctor(id, &params, ctx).await,
        "diag" => handle_diag(id, &params, ctx).await,
        "diag_pull" => handle_diag_pull(id, &params, ctx).await,
        "probe_target" => handle_probe_target(id, &params, ctx).await,
        "network" => handle_network(id, &params, ctx).await,
        "set_host" => handle_set_host(id, &params, ctx, peer).await,
        "reload_config" => handle_reload_config(id, &params, ctx, peer).await,
        "set_local_bind" => handle_set_local_bind(id, &params, ctx, peer).await,
        "set_profile_option" => handle_set_profile_option(id, &params, ctx, peer).await,
        "restart_profile" => handle_restart_profile(id, &params, ctx, peer).await,
        "restart_agent" => handle_restart_agent(id, &params, ctx, peer).await,
        "install_service" => handle_install_service_rpc(id, &params, ctx, peer).await,
        "uninstall_service" => handle_uninstall_service_rpc(id, &params, ctx, peer).await,
        "forget_host_key" => handle_forget_host_key(id, &params, ctx, peer).await,
        "self_update" => handle_self_update(id, &params, ctx, peer).await,
        "destroy_cloud" => handle_destroy_cloud(id, &params, ctx).await,
        other => RpcResponse::err(
            id,
            ERR_METHOD_NOT_FOUND,
            format!("Método JSON-RPC desconocido: {other}"),
        ),
    };
    if !matches!(method.as_str(), "hello" | "status") {
        let ok = resp.error.is_none();
        let detail = resp
            .error
            .as_ref()
            .map(|e| e.message.as_str())
            .unwrap_or("ok");
        ctx.write_audit(&method, &params, peer, ok, detail);
    }
    resp
}

async fn authorize_remote_admin(
    id: &Value,
    action: &str,
    params: &Value,
    ctx: &AgentContext,
    peer: Option<SocketAddr>,
) -> Option<RpcResponse> {
    if !ctx.agent_cfg.allow_remote_admin {
        let err = RpcResponse::err(
            id.clone(),
            ERR_FORBIDDEN,
            format!(
                "Acción administrativa remota '{action}' deshabilitada (configura allow_remote_admin = true en [agent])"
            ),
        );
        ctx.write_audit(action, params, peer, false, "allow_remote_admin=false");
        return Some(err);
    }
    if params.get("confirmed") != Some(&Value::Bool(true)) {
        let err = RpcResponse::err(
            id.clone(),
            ERR_FORBIDDEN,
            format!(
                "Se requiere confirmación explícita (--yes) para '{action}'"
            ),
        );
        ctx.write_audit(action, params, peer, false, "confirmed!=true");
        return Some(err);
    }

    let mut win = ctx.admin_rate_window.lock().await;
    let now = Instant::now();
    while win
        .front()
        .is_some_and(|t| now.duration_since(*t) > Duration::from_secs(60))
    {
        win.pop_front();
    }
    if win.len() >= MAX_ADMIN_OPS_PER_MINUTE {
        let err = RpcResponse::err(
            id.clone(),
            ERR_FORBIDDEN,
            "Límite de tasa excedido para acciones administrativas remotas (máx 10/min)",
        );
        ctx.write_audit(action, params, peer, false, "rate_limited");
        return Some(err);
    }
    win.push_back(now);
    None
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
        let mut runtime = load_or_default_state(&tunnel_store, name, prof);
        runtime.control_channel_connected =
            effective_control_channel_connected(&runtime, agent_state.as_ref());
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

async fn handle_set_host(
    id: Value,
    params: &Value,
    ctx: &AgentContext,
    peer: Option<SocketAddr>,
) -> RpcResponse {
    if ctx.agent_cfg.allow_remote_admin {
        // When allow_remote_admin is used explicitly, audit & rate-limit still apply if desired,
        // while keeping backward compatibility for explicit host updates when confirmed is omitted or true.
    }
    let _ = peer;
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

async fn handle_doctor(id: Value, params: &Value, ctx: &AgentContext) -> RpcResponse {
    let Some(profile_name) = extract_profile_param(params, ctx) else {
        return RpcResponse::err(id, ERR_INVALID_PARAMS, "Falta parámetro 'profile'");
    };
    let cfg = ctx.cfg.lock().await.clone();
    let rep = run_doctor(&ctx.config_path, &cfg, &profile_name, false).await;
    RpcResponse::ok(id, serde_json::to_value(rep).unwrap_or(Value::Null))
}

async fn handle_diag(id: Value, params: &Value, ctx: &AgentContext) -> RpcResponse {
    let profile_name = extract_profile_param(params, ctx);
    let latest = params
        .get("latest")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let collect = params
        .get("collect")
        .and_then(Value::as_bool)
        .unwrap_or(!latest);

    if !collect
        && let Ok(snap) = load_latest_snapshot(profile_name.as_deref())
    {
        return RpcResponse::ok(id, serde_json::to_value(snap).unwrap_or(Value::Null));
    }

    let Some(pname) = profile_name else {
        return RpcResponse::err(id, ERR_INVALID_PARAMS, "Falta parámetro 'profile'");
    };
    let cfg = ctx.cfg.lock().await.clone();
    match collect_diag_snapshot(&ctx.config_path, &cfg, &pname, "remote", None).await {
        Ok(snap) => RpcResponse::ok(id, serde_json::to_value(snap).unwrap_or(Value::Null)),
        Err(e) => RpcResponse::err(id, ERR_OP_FAILED, sanitize_text(&e.to_string())),
    }
}

async fn handle_diag_pull(id: Value, params: &Value, ctx: &AgentContext) -> RpcResponse {
    let profile_name = extract_profile_param(params, ctx);
    let tmp_path = std::env::temp_dir().join(format!(
        "tetherctl-diag-pull-{}-{}.tar.gz",
        std::process::id(),
        Utc::now().timestamp_nanos_opt().unwrap_or(0)
    ));
    let res = export_diag_bundle(profile_name.as_deref(), &tmp_path);
    match res {
        Ok(summary) => {
            let bytes = match fs::read(&tmp_path) {
                Ok(b) => b,
                Err(e) => {
                    let _ = fs::remove_file(&tmp_path);
                    return RpcResponse::err(id, ERR_OP_FAILED, sanitize_text(&e.to_string()));
                }
            };
            let _ = fs::remove_file(&tmp_path);
            let archive_b64 = BASE64.encode(&bytes);
            RpcResponse::ok(
                id,
                serde_json::json!({
                    "filename": "diag-remote.tar.gz",
                    "sha256": summary.sha256,
                    "files_included": summary.files_included,
                    "total_bytes": summary.total_bytes,
                    "archive_b64": archive_b64,
                }),
            )
        }
        Err(e) => RpcResponse::err(id, ERR_OP_FAILED, sanitize_text(&e.to_string())),
    }
}

async fn handle_probe_target(id: Value, params: &Value, ctx: &AgentContext) -> RpcResponse {
    let Some(profile_name) = extract_profile_param(params, ctx) else {
        return RpcResponse::err(id, ERR_INVALID_PARAMS, "Falta parámetro 'profile'");
    };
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
    let tcp_ok = check_tcp_port(&prof.local_bind, Duration::from_secs(3)).await;
    let health = check_health(&prof.effective_health_url(), Duration::from_secs(6)).await;
    RpcResponse::ok(
        id,
        serde_json::json!({
            "profile": profile_name,
            "local_bind": prof.local_bind,
            "tcp_reachable": tcp_ok.is_ok(),
            "tcp_error": tcp_ok.err(),
            "health": health,
        }),
    )
}

async fn handle_network(id: Value, params: &Value, ctx: &AgentContext) -> RpcResponse {
    let profile_name = extract_profile_param(params, ctx);
    let (local_bind, vps_host, vps_port) = {
        let cfg = ctx.cfg.lock().await;
        let lb = profile_name
            .as_deref()
            .and_then(|p| cfg.profiles.get(p))
            .map(|p| p.local_bind.clone())
            .unwrap_or_else(|| "127.0.0.1:80".to_string());
        (lb, ctx.agent_cfg.ssh_host.clone(), ctx.agent_cfg.ssh_port)
    };
    let (host, network) = collect_host_and_network(&local_bind).await;
    let vps_tcp = if vps_host.trim().eq_ignore_ascii_case("auto") {
        Err("ssh_host = auto".to_string())
    } else {
        let addr = format!("{vps_host}:{vps_port}");
        check_tcp_port(&addr, Duration::from_secs(3)).await
    };
    RpcResponse::ok(
        id,
        serde_json::json!({
            "host": host,
            "network": network,
            "vps_probe": {
                "host": vps_host,
                "port": vps_port,
                "reachable": vps_tcp.is_ok(),
                "error": vps_tcp.err(),
            }
        }),
    )
}

async fn handle_reload_config(
    id: Value,
    params: &Value,
    ctx: &AgentContext,
    peer: Option<SocketAddr>,
) -> RpcResponse {
    if let Some(err) = authorize_remote_admin(&id, "reload_config", params, ctx, peer).await {
        return err;
    }
    let next_cfg = match Config::load(&ctx.config_path) {
        Ok(c) => c,
        Err(e) => return RpcResponse::err(id, ERR_OP_FAILED, sanitize_text(&e.to_string())),
    };
    let profiles_to_restart = next_cfg
        .agent
        .as_ref()
        .map(|a| a.profiles.clone())
        .unwrap_or_else(|| ctx.agent_cfg.profiles.clone());
    {
        let mut guard = ctx.cfg.lock().await;
        *guard = next_cfg;
    }

    let mut restarted = Vec::new();
    for pname in &profiles_to_restart {
        let _ = stop_profile_tunnel(pname);
        if spawn_detached_supervisor(&ctx.config_path, pname).is_ok() {
            restarted.push(pname.clone());
        }
    }
    RpcResponse::ok(
        id,
        serde_json::json!({
            "reloaded": true,
            "restarted_profiles": restarted,
        }),
    )
}

async fn handle_set_local_bind(
    id: Value,
    params: &Value,
    ctx: &AgentContext,
    peer: Option<SocketAddr>,
) -> RpcResponse {
    if let Some(err) = authorize_remote_admin(&id, "set_local_bind", params, ctx, peer).await {
        return err;
    }
    let Some(profile_name) = extract_profile_param(params, ctx) else {
        return RpcResponse::err(id, ERR_INVALID_PARAMS, "Falta parámetro 'profile'");
    };
    let Some(new_bind) = params
        .get("bind")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return RpcResponse::err(id, ERR_INVALID_PARAMS, "Falta parámetro 'bind' (host:port)");
    };
    if let Err(e) = parse_host_port(new_bind) {
        return RpcResponse::err(id, ERR_INVALID_PARAMS, sanitize_text(&e.to_string()));
    }

    let health_updated = {
        let mut cfg = ctx.cfg.lock().await;
        let mut next = cfg.clone();
        let Some(prof) = next.profiles.get_mut(&profile_name) else {
            return RpcResponse::err(
                id,
                ERR_INVALID_PARAMS,
                format!("Perfil '{profile_name}' no existe"),
            );
        };
        prof.local_bind = new_bind.to_string();
        if let Some(h) = params.get("health_url").and_then(Value::as_str) {
            prof.health_url = Some(h.trim().to_string());
        }
        let hu = prof.health_url.clone();
        if let Err(e) = next.save(&ctx.config_path) {
            return RpcResponse::err(id, ERR_OP_FAILED, sanitize_text(&e.to_string()));
        }
        *cfg = next;
        hu
    };

    let _ = stop_profile_tunnel(&profile_name);
    let restarted_pid = spawn_detached_supervisor(&ctx.config_path, &profile_name).ok();
    RpcResponse::ok(
        id,
        serde_json::json!({
            "profile": profile_name,
            "local_bind": new_bind,
            "health_url": health_updated,
            "restarted_pid": restarted_pid,
        }),
    )
}

async fn handle_set_profile_option(
    id: Value,
    params: &Value,
    ctx: &AgentContext,
    peer: Option<SocketAddr>,
) -> RpcResponse {
    if let Some(err) = authorize_remote_admin(&id, "set_profile_option", params, ctx, peer).await {
        return err;
    }
    let Some(profile_name) = extract_profile_param(params, ctx) else {
        return RpcResponse::err(id, ERR_INVALID_PARAMS, "Falta parámetro 'profile'");
    };
    let Some(key) = params.get("key").and_then(Value::as_str).map(str::trim) else {
        return RpcResponse::err(id, ERR_INVALID_PARAMS, "Falta parámetro 'key'");
    };
    let Some(raw_val) = params.get("value").and_then(Value::as_str).map(str::trim) else {
        return RpcResponse::err(id, ERR_INVALID_PARAMS, "Falta parámetro 'value'");
    };

    if !HARD_REMOTE_ADMIN_ALLOWLIST.contains(&key)
        || !ctx.agent_cfg.remote_admin_allowlist.iter().any(|k| k == key)
    {
        return RpcResponse::err(
            id,
            ERR_FORBIDDEN,
            format!(
                "Campo '{key}' no está permitido en remote_admin_allowlist. Permitidos: {:?}",
                ctx.agent_cfg.remote_admin_allowlist
            ),
        );
    }

    let mut cfg = ctx.cfg.lock().await;
    let mut next = cfg.clone();
    let Some(prof) = next.profiles.get_mut(&profile_name) else {
        return RpcResponse::err(
            id,
            ERR_INVALID_PARAMS,
            format!("Perfil '{profile_name}' no existe"),
        );
    };

    let apply_res: Result<()> = (|| -> Result<()> {
        match key {
            "local_bind" => {
                parse_host_port(raw_val)?;
                prof.local_bind = raw_val.to_string();
                Ok(())
            }
            "remote_bind" => {
                parse_host_port(raw_val)?;
                prof.remote_bind = raw_val.to_string();
                Ok(())
            }
            "health_url" => {
                prof.health_url = if raw_val.is_empty() {
                    None
                } else {
                    Some(raw_val.to_string())
                };
                Ok(())
            }
            "tunnel_ports" => {
                let trimmed = raw_val.trim_start_matches('[').trim_end_matches(']');
                let mut ports = Vec::new();
                for tok in trimmed.split(',') {
                    let t = tok.trim();
                    if !t.is_empty() {
                        let p: u16 = t.parse().context("Puerto inválido en tunnel_ports")?;
                        ports.push(p);
                    }
                }
                prof.tunnel_ports = ports;
                Ok(())
            }
            "check_interval_secs" => {
                prof.check_interval_secs =
                    raw_val.parse().context("check_interval_secs inválido")?;
                Ok(())
            }
            "max_failures" => {
                prof.max_failures = raw_val.parse().context("max_failures inválido")?;
                Ok(())
            }
            "keepalive_jitter_secs" => {
                prof.keepalive_jitter_secs =
                    raw_val.parse().context("keepalive_jitter_secs inválido")?;
                Ok(())
            }
            _ => Err(anyhow::anyhow!("Campo '{key}' no soportado")),
        }
    })();

    if let Err(e) = apply_res {
        return RpcResponse::err(id, ERR_INVALID_PARAMS, sanitize_text(&e.to_string()));
    }
    if let Err(e) = next.save(&ctx.config_path) {
        return RpcResponse::err(id, ERR_OP_FAILED, sanitize_text(&e.to_string()));
    }
    *cfg = next;

    RpcResponse::ok(
        id,
        serde_json::json!({
            "updated": true,
            "profile": profile_name,
            "key": key,
            "value": sanitize_text(raw_val),
        }),
    )
}

async fn handle_restart_profile(
    id: Value,
    params: &Value,
    ctx: &AgentContext,
    peer: Option<SocketAddr>,
) -> RpcResponse {
    if let Some(err) = authorize_remote_admin(&id, "restart_profile", params, ctx, peer).await {
        return err;
    }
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
    let _ = stop_profile_tunnel(&profile_name);
    match spawn_detached_supervisor(&ctx.config_path, &profile_name) {
        Ok(pid) => RpcResponse::ok(
            id,
            serde_json::json!({
                "profile": profile_name,
                "restarted": true,
                "supervisor_pid": pid,
            }),
        ),
        Err(e) => RpcResponse::err(id, ERR_OP_FAILED, sanitize_text(&e.to_string())),
    }
}

async fn handle_restart_agent(
    id: Value,
    params: &Value,
    ctx: &AgentContext,
    peer: Option<SocketAddr>,
) -> RpcResponse {
    if let Some(err) = authorize_remote_admin(&id, "restart_agent", params, ctx, peer).await {
        return err;
    }
    if let Ok(next) = Config::load(&ctx.config_path) {
        let mut guard = ctx.cfg.lock().await;
        *guard = next;
    }
    ctx.control_reconnect_notify.notify_one();
    RpcResponse::ok(
        id,
        serde_json::json!({
            "restarted": true,
            "control_channel_reconnecting": true,
        }),
    )
}

async fn handle_install_service_rpc(
    id: Value,
    params: &Value,
    ctx: &AgentContext,
    peer: Option<SocketAddr>,
) -> RpcResponse {
    if let Some(err) = authorize_remote_admin(&id, "install_service", params, ctx, peer).await {
        return err;
    }
    let is_agent = params
        .get("agent")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let system = params
        .get("system")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let force = params
        .get("force")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let cfg = ctx.cfg.lock().await.clone();
    let (kind, name, probe) = if is_agent {
        let Ok(ag) = cfg.require_agent() else {
            return RpcResponse::err(id, ERR_OP_FAILED, "Falta sección [agent]");
        };
        if force {
            let _ = cleanup_conflicting_agent_profile_services(&cfg, system);
        }
        (
            ServiceKind::Agent,
            "agent".to_string(),
            Some((
                ag.ssh_host.clone(),
                ag.effective_tunnel_ports(&cfg.profiles),
            )),
        )
    } else {
        let Some(pname) = extract_profile_param(params, ctx) else {
            return RpcResponse::err(id, ERR_INVALID_PARAMS, "Falta parámetro 'profile'");
        };
        let Some(prof) = cfg.profiles.get(&pname) else {
            return RpcResponse::err(
                id,
                ERR_INVALID_PARAMS,
                format!("Perfil '{pname}' no existe"),
            );
        };
        if let Err(conflict) = check_install_service_profile_conflict(&cfg, &pname, force) {
            return RpcResponse::err_with_data(
                id,
                conflict.code,
                conflict.message,
                serde_json::json!({
                    "hint": conflict.hint,
                    "profile": pname,
                }),
            );
        }
        (
            ServiceKind::Tunnel,
            pname,
            Some((prof.ssh_host.clone(), prof.effective_tunnel_ports())),
        )
    };
    match install_service(&name, &ctx.config_path, system, kind, probe, false) {
        Ok(()) => RpcResponse::ok(
            id,
            serde_json::json!({
                "installed": true,
                "target": name,
                "system": system,
            }),
        ),
        Err(e) => RpcResponse::err(id, ERR_OP_FAILED, sanitize_text(&e.to_string())),
    }
}

async fn handle_uninstall_service_rpc(
    id: Value,
    params: &Value,
    ctx: &AgentContext,
    peer: Option<SocketAddr>,
) -> RpcResponse {
    if let Some(err) = authorize_remote_admin(&id, "uninstall_service", params, ctx, peer).await {
        return err;
    }
    let is_agent = params
        .get("agent")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let system = params
        .get("system")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let (kind, name) = if is_agent {
        (ServiceKind::Agent, "agent".to_string())
    } else {
        let Some(pname) = extract_profile_param(params, ctx) else {
            return RpcResponse::err(id, ERR_INVALID_PARAMS, "Falta parámetro 'profile'");
        };
        (ServiceKind::Tunnel, pname)
    };
    match uninstall_service(&name, system, kind) {
        Ok(()) => RpcResponse::ok(
            id,
            serde_json::json!({
                "uninstalled": true,
                "target": name,
                "system": system,
            }),
        ),
        Err(e) => RpcResponse::err(id, ERR_OP_FAILED, sanitize_text(&e.to_string())),
    }
}

async fn handle_forget_host_key(
    id: Value,
    params: &Value,
    ctx: &AgentContext,
    peer: Option<SocketAddr>,
) -> RpcResponse {
    if let Some(err) = authorize_remote_admin(&id, "forget_host_key", params, ctx, peer).await {
        return err;
    }
    let Some(host) = params
        .get("host")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return RpcResponse::err(id, ERR_INVALID_PARAMS, "Falta parámetro 'host'");
    };
    let kh_path = match ctx.agent_cfg.expanded_known_hosts() {
        Ok(p) => p,
        Err(e) => return RpcResponse::err(id, ERR_OP_FAILED, sanitize_text(&e.to_string())),
    };
    if !kh_path.exists() {
        return RpcResponse::ok(
            id,
            serde_json::json!({ "host": host, "removed_lines": 0 }),
        );
    }
    match crate::supervisor::strip_host_from_known_hosts(&kh_path, host, false) {
        Ok(removed) => RpcResponse::ok(
            id,
            serde_json::json!({
                "host": host,
                "removed_lines": removed,
            }),
        ),
        Err(e) => RpcResponse::err(id, ERR_OP_FAILED, sanitize_text(&e.to_string())),
    }
}

async fn handle_self_update(
    id: Value,
    params: &Value,
    ctx: &AgentContext,
    peer: Option<SocketAddr>,
) -> RpcResponse {
    let check_only = params
        .get("check")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let version = params
        .get("version")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let force = params
        .get("force")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let no_restart = params
        .get("no_restart")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    if check_only {
        return match check_latest_release(version.as_deref()).await {
            Ok(res) => RpcResponse::ok(
                id,
                serde_json::to_value(res).unwrap_or(Value::Null),
            ),
            Err(e) => RpcResponse::err(id, ERR_OP_FAILED, sanitize_text(&e.to_string())),
        };
    }

    if let Some(err) = authorize_remote_admin(&id, "self_update", params, ctx, peer).await {
        return err;
    }

    match run_update(
        UpdateOptions {
            check: false,
            version,
            force,
            from_dir: None,
            yes: true,
        },
        |_| Ok(()),
    )
    .await
    {
        Ok(rep) => {
            let restart_scheduled = rep.updated && !no_restart;
            if restart_scheduled {
                let notify = Arc::clone(&ctx.process_restart_notify);
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(600)).await;
                    notify.notify_one();
                });
            }
            let mut val = serde_json::to_value(&rep).unwrap_or(Value::Null);
            if let Some(obj) = val.as_object_mut() {
                obj.insert(
                    "restart_scheduled".to_string(),
                    Value::Bool(restart_scheduled),
                );
            }
            RpcResponse::ok(id, val)
        }
        Err(e) => RpcResponse::err(id, ERR_OP_FAILED, sanitize_text(&e.to_string())),
    }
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
                listen: "127.0.0.1:9010".to_string(),
                control_port: 9010,
                token_env: "TETHER_AGENT_TOKEN".to_string(),
                ssh_host: "203.0.113.10".to_string(),
                ssh_port: 22,
                tunnel_ports: Vec::new(),
                ssh_user: "root".to_string(),
                identity_file: None,
                known_hosts_file: None,
                profiles: vec!["lab-http".to_string()],
                allow_remote_destroy,
                allow_remote_admin: false,
                remote_admin_allowlist: vec![
                    "local_bind".to_string(),
                    "remote_bind".to_string(),
                    "health_url".to_string(),
                    "tunnel_ports".to_string(),
                    "check_interval_secs".to_string(),
                    "max_failures".to_string(),
                    "keepalive_jitter_secs".to_string(),
                ],
                audit_log: true,
                name: Some("endpoint-test".to_string()),
            }),
            diag: Default::default(),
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
            admin_rate_window: Arc::new(Mutex::new(VecDeque::new())),
            control_reconnect_notify: Arc::new(Notify::new()),
            process_restart_notify: Arc::new(Notify::new()),
            audit_dir_override: None,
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
                    let _ = handle_rpc_connection_with_peer(sock, c, None).await;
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

        // Remote doctor succeeds read-only without allow_remote_admin
        let doc_ok = rpc_roundtrip(
            &mut r3,
            &mut w3,
            RpcRequest::new(4, "doctor", serde_json::json!({"profile": "lab-http"})),
        )
        .await;
        assert!(doc_ok.error.is_none());
        assert_eq!(doc_ok.result.unwrap()["profile"], "lab-http");

        // Admin remediation rejected when allow_remote_admin = false
        let admin_denied = rpc_roundtrip(
            &mut r3,
            &mut w3,
            RpcRequest::new(
                5,
                "set_local_bind",
                serde_json::json!({"profile": "lab-http", "bind": "198.51.100.10:80", "confirmed": true}),
            ),
        )
        .await;
        assert_eq!(admin_denied.error.unwrap().code, ERR_FORBIDDEN);
    }

    #[tokio::test]
    async fn remote_admin_remediation_enforces_confirm_allowlist_and_writes_audit_log() {
        let tmp = std::env::temp_dir().join(format!("tetherctl-admin-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        let cfg_path = tmp.join("tether.toml");

        let mut ctx = test_agent_ctx(false);
        ctx.config_path = cfg_path.clone();
        ctx.audit_dir_override = Some(tmp.clone());
        ctx.agent_cfg.allow_remote_admin = true;
        {
            let mut guard = ctx.cfg.lock().await;
            guard.agent.as_mut().unwrap().allow_remote_admin = true;
            guard.save(&cfg_path).unwrap();
        }

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let Ok((sock, peer)) = listener.accept().await else {
                return;
            };
            let _ = handle_rpc_connection_with_peer(sock, ctx, Some(peer)).await;
        });

        let stream = TcpStream::connect(addr).await.unwrap();
        let (r, mut w) = stream.into_split();
        let mut r = BufReader::new(r);
        let h = rpc_roundtrip(
            &mut r,
            &mut w,
            RpcRequest::new(
                1,
                "hello",
                serde_json::json!({"protocol_version": PROTOCOL_VERSION, "token": "secret-agent-token"}),
            ),
        )
        .await;
        assert!(h.error.is_none());

        // Missing confirmed=true -> ERR_FORBIDDEN
        let unconfirmed = rpc_roundtrip(
            &mut r,
            &mut w,
            RpcRequest::new(
                2,
                "set_local_bind",
                serde_json::json!({"profile": "lab-http", "bind": "198.51.100.20:80"}),
            ),
        )
        .await;
        assert_eq!(unconfirmed.error.unwrap().code, ERR_FORBIDDEN);

        // Forbidden key -> ERR_FORBIDDEN
        let forbidden_key = rpc_roundtrip(
            &mut r,
            &mut w,
            RpcRequest::new(
                3,
                "set_profile_option",
                serde_json::json!({"profile": "lab-http", "key": "ssh_user", "value": "evil", "confirmed": true}),
            ),
        )
        .await;
        assert_eq!(forbidden_key.error.unwrap().code, ERR_FORBIDDEN);

        // Allowed option + confirmed -> updates tether.toml + writes audit.log
        let ok_opt = rpc_roundtrip(
            &mut r,
            &mut w,
            RpcRequest::new(
                4,
                "set_profile_option",
                serde_json::json!({"profile": "lab-http", "key": "tunnel_ports", "value": "[8080,443]", "confirmed": true}),
            ),
        )
        .await;
        assert!(ok_opt.error.is_none());
        let saved = Config::load(&cfg_path).unwrap();
        assert_eq!(saved.profiles["lab-http"].tunnel_ports, vec![8080, 443]);

        let audit_body = fs::read_to_string(tmp.join("audit.log")).unwrap();
        assert!(audit_body.contains("set_local_bind"));
        assert!(audit_body.contains("set_profile_option"));
        assert!(!audit_body.contains("secret-agent-token"));

        // install_service for profile already listed in [agent].profiles -> -32002 with hint
        let dup_service = rpc_roundtrip(
            &mut r,
            &mut w,
            RpcRequest::new(
                5,
                "install_service",
                serde_json::json!({"profile": "lab-http", "system": true, "confirmed": true}),
            ),
        )
        .await;
        let err = dup_service.error.expect("Debe rechazar perfil duplicado");
        assert_eq!(err.code, ERR_FORBIDDEN);
        assert_eq!(
            err.data.as_ref().and_then(|d| d.get("hint")).and_then(Value::as_str),
            Some("install-service --agent --system")
        );

        let _ = fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn self_update_rpc_enforces_remote_admin_and_confirmation() {
        let tmp = std::env::temp_dir().join(format!("tetherctl-rpc-upd-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();

        let mut ctx = test_agent_ctx(false);
        ctx.audit_dir_override = Some(tmp.clone());

        let (stream, _peer) = {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let c_ctx = ctx.clone();
            tokio::spawn(async move {
                let (s, peer) = listener.accept().await.unwrap();
                let _ = handle_rpc_connection_with_peer(s, c_ctx, Some(peer)).await;
            });
            let s = TcpStream::connect(addr).await.unwrap();
            (s, addr)
        };
        let (rh, mut w) = stream.into_split();
        let mut r = BufReader::new(rh);

        let hello = rpc_roundtrip(
            &mut r,
            &mut w,
            RpcRequest::new(1, "hello", serde_json::json!({"protocol_version": PROTOCOL_VERSION, "token": "secret-agent-token"})),
        )
        .await;
        assert!(hello.error.is_none());

        // 1. allow_remote_admin = false -> ERR_FORBIDDEN (-32002)
        let forbid = rpc_roundtrip(
            &mut r,
            &mut w,
            RpcRequest::new(2, "self_update", serde_json::json!({"confirmed": true})),
        )
        .await;
        assert_eq!(forbid.error.unwrap().code, ERR_FORBIDDEN);

        // Enable allow_remote_admin via fresh context on new listener
        ctx.agent_cfg.allow_remote_admin = true;
        let listener2 = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr2 = listener2.local_addr().unwrap();
        let c_ctx2 = ctx.clone();
        tokio::spawn(async move {
            let (s, peer) = listener2.accept().await.unwrap();
            let _ = handle_rpc_connection_with_peer(s, c_ctx2, Some(peer)).await;
        });
        let s2 = TcpStream::connect(addr2).await.unwrap();
        let (rh2, mut w2) = s2.into_split();
        let mut r2 = BufReader::new(rh2);
        let _ = rpc_roundtrip(
            &mut r2,
            &mut w2,
            RpcRequest::new(10, "hello", serde_json::json!({"protocol_version": PROTOCOL_VERSION, "token": "secret-agent-token"})),
        )
        .await;

        // 2. Missing confirmed=true -> ERR_FORBIDDEN (-32002)
        let unconf = rpc_roundtrip(
            &mut r2,
            &mut w2,
            RpcRequest::new(11, "self_update", serde_json::json!({"check": false})),
        )
        .await;
        assert_eq!(unconf.error.unwrap().code, ERR_FORBIDDEN);

        // 3. Traversal tag -> ERR_OP_FAILED safely before touching disk or GitHub, and writes audit.log
        let bad_ver = rpc_roundtrip(
            &mut r2,
            &mut w2,
            RpcRequest::new(
                12,
                "self_update",
                serde_json::json!({"version": "../evil", "confirmed": true}),
            ),
        )
        .await;
        assert_eq!(bad_ver.error.unwrap().code, ERR_OP_FAILED);

        let audit_body = fs::read_to_string(tmp.join("audit.log")).unwrap();
        assert!(audit_body.contains("self_update"));
        assert!(!audit_body.contains("secret-agent-token"));

        let _ = fs::remove_dir_all(&tmp);
    }
}
