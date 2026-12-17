use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::task::{Context as TaskContext, Poll};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use russh::client::{self, AuthResult, ChannelOpenHandle, DisconnectReason, Msg, Session};
use russh::keys::agent::client::{AgentClient, AgentStream};
use russh::keys::known_hosts::{check_known_hosts_path, learn_known_hosts_path};
use russh::keys::{PrivateKeyWithHashAlg, PublicKeyOrCertificate, load_secret_key};
use russh::{Channel, ChannelOpenFailure, Disconnect};
use socket2::{SockRef, TcpKeepalive};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, ReadBuf, copy_bidirectional};
use tokio::net::{TcpListener, TcpStream};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::oneshot;
use tracing::{debug, info, warn};

use crate::config::{ProfileConfig, TunnelMode, parse_host_port};
use crate::health::{check_tcp_port, sanitize_text};
use crate::supervisor::fast_entropy_u64;

pub const SERVER_ALIVE_INTERVAL_SECS: u64 = 15;
pub const SERVER_ALIVE_COUNT_MAX: usize = 3;

/// Compute ServerAliveInterval in seconds around 15s (`15 ± jitter_secs`, clamped >= 1s).
pub fn effective_keepalive_interval_secs(jitter_secs: u64) -> u64 {
    if jitter_secs == 0 {
        return SERVER_ALIVE_INTERVAL_SECS;
    }
    let min = SERVER_ALIVE_INTERVAL_SECS.saturating_sub(jitter_secs).max(1);
    let max = SERVER_ALIVE_INTERVAL_SECS.saturating_add(jitter_secs);
    let span = max - min + 1;
    min + (fast_entropy_u64() % span)
}

/// Build the `russh::client::Config` enforcing `ServerAliveInterval` and `ServerAliveCountMax=3`.
pub fn build_russh_config() -> client::Config {
    build_russh_config_with_jitter(0)
}

pub fn build_russh_config_with_jitter(jitter_secs: u64) -> client::Config {
    let interval = effective_keepalive_interval_secs(jitter_secs);
    client::Config {
        keepalive_interval: Some(Duration::from_secs(interval)),
        keepalive_max: SERVER_ALIVE_COUNT_MAX,
        ..Default::default()
    }
}

/// Build the exact OpenSSH CLI arguments for fallback mode, enforcing `-N` (no remote shell/command),
/// key-only/agent auth, keepalives, `ExitOnForwardFailure=yes`, and `StrictHostKeyChecking=accept-new`.
pub fn build_openssh_args(profile: &ProfileConfig) -> Result<Vec<String>> {
    let identity = profile.expanded_identity_file()?;
    let known_hosts = profile.expanded_known_hosts()?;
    let (local_host, local_port) = parse_host_port(&profile.local_bind)?;
    let (remote_host, remote_port) = parse_host_port(&profile.remote_bind)?;

    let forward_flag = match profile.mode {
        TunnelMode::Local => "-L",
        TunnelMode::Reverse => "-R",
    };
    let forward_spec = match profile.mode {
        TunnelMode::Local => format!(
            "{}:{}:{}:{}",
            fmt_host_for_ssh(&local_host),
            local_port,
            fmt_host_for_ssh(&remote_host),
            remote_port
        ),
        TunnelMode::Reverse => format!(
            "{}:{}:{}:{}",
            fmt_host_for_ssh(&remote_host),
            remote_port,
            fmt_host_for_ssh(&local_host),
            local_port
        ),
    };

    let keepalive_secs = effective_keepalive_interval_secs(profile.keepalive_jitter_secs);
    let mut args = vec![
        "-N".to_string(),
        "-T".to_string(),
        "-o".to_string(),
        "BatchMode=yes".to_string(),
        "-o".to_string(),
        "PasswordAuthentication=no".to_string(),
        "-o".to_string(),
        "KbdInteractiveAuthentication=no".to_string(),
        "-o".to_string(),
        format!("ServerAliveInterval={keepalive_secs}"),
        "-o".to_string(),
        format!("ServerAliveCountMax={SERVER_ALIVE_COUNT_MAX}"),
        "-o".to_string(),
        "TCPKeepAlive=yes".to_string(),
        "-o".to_string(),
        "ExitOnForwardFailure=yes".to_string(),
        "-o".to_string(),
        "StrictHostKeyChecking=accept-new".to_string(),
        "-o".to_string(),
        format!("UserKnownHostsFile={}", known_hosts.to_string_lossy()),
    ];

    if let Some(proxy_cmd) = &profile.proxy_command {
        args.push("-o".to_string());
        args.push(format!("ProxyCommand={}", proxy_cmd.trim()));
    }

    if let Some(id_path) = identity {
        args.push("-o".to_string());
        args.push("IdentitiesOnly=yes".to_string());
        args.push("-i".to_string());
        args.push(id_path.to_string_lossy().into_owned());
    }

    args.extend([
        "-p".to_string(),
        profile.ssh_port.to_string(),
        forward_flag.to_string(),
        forward_spec,
        format!("{}@{}", profile.ssh_user, profile.ssh_host),
    ]);
    Ok(args)
}

fn fmt_host_for_ssh(host: &str) -> String {
    if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]")
    } else {
        host.to_string()
    }
}

/// Probe candidate `ports` in order against `host` and return `(selected_port, was_reachable)`.
pub async fn select_reachable_tunnel_port(
    host: &str,
    ports: &[u16],
    per_port_timeout: Duration,
) -> (u16, bool) {
    let first = ports.first().copied().unwrap_or(22);
    let formatted_host = fmt_host_for_ssh(host);
    for &port in ports {
        let addr = format!("{formatted_host}:{port}");
        if check_tcp_port(&addr, per_port_timeout).await.is_ok() {
            return (port, true);
        }
    }
    (first, false)
}

pub struct TunnelHandler {
    ssh_host: String,
    ssh_port: u16,
    known_hosts_path: PathBuf,
    allow_reverse_forward: bool,
    local_target: Option<String>,
    disconnect_tx: Option<oneshot::Sender<Option<String>>>,
}

impl TunnelHandler {
    fn notify_disconnect(&mut self, reason: Option<String>) {
        if let Some(tx) = self.disconnect_tx.take() {
            let _ = tx.send(reason);
        }
    }
}

impl Drop for TunnelHandler {
    fn drop(&mut self) {
        self.notify_disconnect(None);
    }
}

impl client::Handler for TunnelHandler {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        server_public_key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let pubkey = server_public_key.public_key();
        match check_known_hosts_path(&self.ssh_host, self.ssh_port, &pubkey, &self.known_hosts_path)
        {
            Ok(true) => {
                debug!(
                    host = %self.ssh_host,
                    port = self.ssh_port,
                    "Host key verificada contra known_hosts"
                );
                Ok(true)
            }
            Ok(false) => {
                info!(
                    host = %self.ssh_host,
                    port = self.ssh_port,
                    known_hosts = %self.known_hosts_path.display(),
                    "StrictHostKeyChecking=accept-new: registrando nueva llave de host"
                );
                if let Err(e) = learn_known_hosts_path(
                    &self.ssh_host,
                    self.ssh_port,
                    &pubkey,
                    &self.known_hosts_path,
                ) {
                    warn!(
                        error = %sanitize_text(&e.to_string()),
                        "No se pudo guardar la llave del servidor en known_hosts; rechazando conexión"
                    );
                    return Ok(false);
                }
                Ok(true)
            }
            Err(e) => {
                warn!(
                    host = %self.ssh_host,
                    port = self.ssh_port,
                    error = %sanitize_text(&e.to_string()),
                    "La llave del servidor SSH no coincide con known_hosts; conexión rechazada"
                );
                Ok(false)
            }
        }
    }

    async fn server_channel_open_forwarded_tcpip(
        &mut self,
        channel: Channel<Msg>,
        connected_address: &str,
        connected_port: u32,
        originator_address: &str,
        originator_port: u32,
        reply: ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        if !self.allow_reverse_forward {
            warn!("Canal forwarded-tcpip rechazado en sesión local");
            reply.reject(ChannelOpenFailure::AdministrativelyProhibited).await;
            return Ok(());
        }

        let Some(target) = self.local_target.clone() else {
            reply.reject(ChannelOpenFailure::ConnectFailed).await;
            return Ok(());
        };

        debug!(
            connected = %format!("{connected_address}:{connected_port}"),
            originator = %format!("{originator_address}:{originator_port}"),
            target = %target,
            "Nueva conexión entrante por túnel inverso"
        );

        reply.accept().await;

        tokio::spawn(async move {
            let mut local_stream = match TcpStream::connect(&target).await {
                Ok(s) => s,
                Err(e) => {
                    warn!(
                        target = %target,
                        error = %sanitize_text(&e.to_string()),
                        "No se pudo conectar al destino local en túnel inverso"
                    );
                    return;
                }
            };
            let _ = local_stream.set_nodelay(true);
            let mut ssh_stream = channel.into_stream();
            if let Err(e) = copy_bidirectional(&mut local_stream, &mut ssh_stream).await {
                debug!(error = %sanitize_text(&e.to_string()), "Fin de flujo en túnel inverso");
            }
        });

        Ok(())
    }

    async fn disconnected(
        &mut self,
        reason: DisconnectReason<Self::Error>,
    ) -> Result<(), Self::Error> {
        match reason {
            DisconnectReason::ReceivedDisconnect(info) => {
                let msg = sanitize_text(&info.message);
                self.notify_disconnect(Some(format!("Desconexión remota: {msg}")));
                Ok(())
            }
            DisconnectReason::Error(e) => {
                let msg = sanitize_text(&e.to_string());
                self.notify_disconnect(Some(format!("Error de sesión SSH: {msg}")));
                Err(e)
            }
        }
    }
}

struct ProxyCommandStream {
    _child: Child,
    stdin: ChildStdin,
    stdout: ChildStdout,
}

impl AsyncRead for ProxyCommandStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.stdout).poll_read(cx, buf)
    }
}

impl AsyncWrite for ProxyCommandStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        Pin::new(&mut self.stdin).poll_write(cx, buf)
    }

    fn poll_flush(
        mut self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
    ) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.stdin).poll_flush(cx)
    }

    fn poll_shutdown(
        mut self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
    ) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.stdin).poll_shutdown(cx)
    }
}

fn spawn_proxy_command(template: &str, host: &str, port: u16) -> Result<ProxyCommandStream> {
    let expanded = template
        .replace("%h", host)
        .replace("%p", &port.to_string());

    #[cfg(windows)]
    let mut cmd = {
        let mut c = Command::new("cmd");
        c.args(["/C", &expanded]);
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        c.creation_flags(CREATE_NO_WINDOW);
        c
    };
    #[cfg(not(windows))]
    let mut cmd = {
        let mut c = Command::new("/bin/sh");
        c.args(["-c", &expanded]);
        c
    };

    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);

    let mut child = cmd.spawn().with_context(|| {
        format!(
            "No se pudo lanzar ProxyCommand '{}'",
            sanitize_text(&expanded)
        )
    })?;
    let stdin = child
        .stdin
        .take()
        .context("ProxyCommand sin stdin disponible")?;
    let stdout = child
        .stdout
        .take()
        .context("ProxyCommand sin stdout disponible")?;
    Ok(ProxyCommandStream {
        _child: child,
        stdin,
        stdout,
    })
}

/// Connect and authenticate an SSH session using `russh` (`-N` semantics).
/// Supports key file authentication, OS `ssh-agent`, keepalive jitter, and optional `ProxyCommand`.
#[allow(clippy::too_many_arguments)]
pub async fn connect_russh_session(
    ssh_host: &str,
    ssh_port: u16,
    ssh_user: &str,
    identity_file: Option<&Path>,
    known_hosts_path: &Path,
    allow_reverse_forward: bool,
    local_target: Option<String>,
    keepalive_jitter_secs: u64,
    proxy_command: Option<&str>,
) -> Result<(
    Arc<client::Handle<TunnelHandler>>,
    oneshot::Receiver<Option<String>>,
)> {
    let config = Arc::new(build_russh_config_with_jitter(keepalive_jitter_secs));
    let (disconnect_tx, disconnect_rx) = oneshot::channel();
    let handler = TunnelHandler {
        ssh_host: ssh_host.to_string(),
        ssh_port,
        known_hosts_path: known_hosts_path.to_path_buf(),
        allow_reverse_forward,
        local_target,
        disconnect_tx: Some(disconnect_tx),
    };

    let mut handle = if let Some(pc) = proxy_command.map(str::trim).filter(|s| !s.is_empty()) {
        let proxy_stream = spawn_proxy_command(pc, ssh_host, ssh_port)?;
        tokio::time::timeout(
            Duration::from_secs(20),
            client::connect_stream(config, proxy_stream, handler),
        )
        .await
        .with_context(|| {
            format!("Timeout en handshake SSH (ProxyCommand) hacia {ssh_host}:{ssh_port}")
        })?
        .map_err(|e| {
            anyhow::anyhow!(
                "Handshake SSH (ProxyCommand) fallido: {}",
                sanitize_text(&e.to_string())
            )
        })?
    } else {
        let ssh_target = format!("{}:{ssh_port}", fmt_host_for_ssh(ssh_host));
        let tcp_stream =
            tokio::time::timeout(Duration::from_secs(15), TcpStream::connect(&ssh_target))
                .await
                .with_context(|| format!("Timeout conectando por TCP a {ssh_target}"))?
                .with_context(|| format!("No se pudo conectar por TCP a {ssh_target}"))?;
        configure_tcp_keepalive(&tcp_stream);
        tokio::time::timeout(
            Duration::from_secs(20),
            client::connect_stream(config, tcp_stream, handler),
        )
        .await
        .with_context(|| format!("Timeout en handshake SSH hacia {ssh_target}"))?
        .map_err(|e| anyhow::anyhow!("Handshake SSH fallido: {}", sanitize_text(&e.to_string())))?
    };

    authenticate_session(&mut handle, ssh_user, ssh_host, identity_file).await?;
    Ok((Arc::new(handle), disconnect_rx))
}

async fn authenticate_session(
    handle: &mut client::Handle<TunnelHandler>,
    ssh_user: &str,
    ssh_host: &str,
    identity_file: Option<&Path>,
) -> Result<()> {
    if let Some(id_path) = identity_file {
        if !id_path.exists() {
            bail!(
                "Archivo de identidad SSH no encontrado: {}",
                id_path.display()
            );
        }

        match load_secret_key(id_path, None) {
            Ok(key) => {
                let rsa_hash = if key.algorithm().is_rsa() {
                    handle
                        .best_supported_rsa_hash()
                        .await
                        .ok()
                        .flatten()
                        .flatten()
                } else {
                    None
                };
                let auth_key = PrivateKeyWithHashAlg::new(Arc::new(key), rsa_hash);
                let auth_res = handle
                    .authenticate_publickey(ssh_user, auth_key)
                    .await
                    .map_err(|e| {
                        anyhow::anyhow!(
                            "Error autenticando por llave pública: {}",
                            sanitize_text(&e.to_string())
                        )
                    })?;

                if auth_res.success() {
                    return Ok(());
                }
                bail!(
                    "Autenticación por llave pública rechazada para {ssh_user}@{ssh_host}"
                );
            }
            Err(file_err) => {
                // If key is passphrase-protected, attempt OS ssh-agent before failing.
                if try_agent_auth(handle, ssh_user).await.unwrap_or(false) {
                    return Ok(());
                }
                bail!(
                    "No se pudo cargar la llave privada SSH en {} ({}) y no se logró autenticar con ssh-agent",
                    id_path.display(),
                    sanitize_text(&file_err.to_string())
                );
            }
        }
    }

    if try_agent_auth(handle, ssh_user).await? {
        return Ok(());
    }

    bail!("Autenticación vía ssh-agent rechazada o sin identidades válidas para {ssh_user}@{ssh_host}")
}

async fn try_agent_auth(handle: &mut client::Handle<TunnelHandler>, ssh_user: &str) -> Result<bool> {
    let mut agent = connect_os_ssh_agent().await?;
    if let Some(binding) = handle.agent_session_binding().cloned() {
        let _ = agent.bind_session(&binding, false).await;
    }
    let identities = agent
        .request_identities()
        .await
        .map_err(|e| anyhow::anyhow!("Error consultando identidades en ssh-agent: {e}"))?;

    if identities.is_empty() {
        bail!("ssh-agent no tiene llaves cargadas");
    }

    let rsa_hash = handle
        .best_supported_rsa_hash()
        .await
        .ok()
        .flatten()
        .flatten();

    for ident in identities {
        let pubkey = ident.public_key().into_owned();
        let hash_alg = if pubkey.algorithm().is_rsa() {
            rsa_hash
        } else {
            None
        };
        if let Ok(AuthResult::Success) = handle
            .authenticate_publickey_with(ssh_user, pubkey, hash_alg, &mut agent)
            .await
        {
            info!(user = %ssh_user, "Sesión SSH autenticada vía ssh-agent");
            return Ok(true);
        }
    }

    Ok(false)
}

#[cfg(unix)]
async fn connect_os_ssh_agent()
-> Result<AgentClient<Box<dyn AgentStream + Send + Unpin>>> {
    let client = AgentClient::connect_env()
        .await
        .context("No se pudo conectar a SSH_AUTH_SOCK")?;
    Ok(client.dynamic())
}

#[cfg(windows)]
async fn connect_os_ssh_agent()
-> Result<AgentClient<Box<dyn AgentStream + Send + Unpin>>> {
    if let Ok(pipe) = AgentClient::connect_named_pipe(r"\\.\pipe\openssh-ssh-agent").await {
        return Ok(pipe.dynamic());
    }
    let pageant = AgentClient::connect_pageant()
        .await
        .context("No se encontró agente OpenSSH (named pipe) ni Pageant activo en Windows")?;
    Ok(pageant.dynamic())
}

/// Open a direct-tcpip stream over an existing authenticated SSH handle.
pub async fn open_direct_tcpip_channel(
    handle: &client::Handle<TunnelHandler>,
    remote_host: &str,
    remote_port: u16,
) -> Result<impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static> {
    let channel = handle
        .channel_open_direct_tcpip(remote_host, u32::from(remote_port), "127.0.0.1", 0)
        .await
        .map_err(|e| anyhow::anyhow!("direct-tcpip fallido: {}", sanitize_text(&e.to_string())))?;
    Ok(channel.into_stream())
}

/// Run a single SSH tunnel session using `russh` (`-N` semantics: no shell, no remote exec).
/// Returns when the session disconnects or a shutdown signal is received.
pub async fn run_russh_tunnel(profile: &ProfileConfig) -> Result<()> {
    let identity_path = profile.expanded_identity_file()?;
    let known_hosts_path = profile.expanded_known_hosts()?;
    let local_target = match profile.mode {
        TunnelMode::Reverse => Some(normalize_connect_bind(&profile.local_bind)?),
        TunnelMode::Local => None,
    };

    let (handle, disconnect_rx) = connect_russh_session(
        &profile.ssh_host,
        profile.ssh_port,
        &profile.ssh_user,
        identity_path.as_deref(),
        &known_hosts_path,
        profile.mode == TunnelMode::Reverse,
        local_target,
        profile.keepalive_jitter_secs,
        profile.proxy_command.as_deref(),
    )
    .await?;

    info!(
        mode = %profile.mode,
        ssh_host = %profile.ssh_host,
        ssh_port = profile.ssh_port,
        local_bind = %profile.local_bind,
        remote_bind = %profile.remote_bind,
        "Sesión SSH autenticada (-N, sin shell)"
    );

    match profile.mode {
        TunnelMode::Local => run_local_forward(handle, profile, disconnect_rx).await,
        TunnelMode::Reverse => {
            let (remote_host, remote_port) = parse_host_port(&profile.remote_bind)?;
            run_reverse_forward_loop(handle, &remote_host, remote_port, &profile.local_bind, disconnect_rx)
                .await
        }
    }
}

/// Maintain the dedicated control-plane reverse tunnel `-R 127.0.0.1:<control_port>:127.0.0.1:<listen_port>`
/// used by `tetherctl agent` to expose JSON-RPC over the VPS without shell/exec.
#[allow(clippy::too_many_arguments)]
pub async fn run_control_reverse_tunnel(
    ssh_host: &str,
    ssh_port: u16,
    ssh_user: &str,
    identity_file: Option<&Path>,
    known_hosts_path: &Path,
    control_port: u16,
    local_listen_bind: &str,
    ready_tx: Option<oneshot::Sender<()>>,
) -> Result<()> {
    let local_target = normalize_connect_bind(local_listen_bind)?;
    let (handle, disconnect_rx) = connect_russh_session(
        ssh_host,
        ssh_port,
        ssh_user,
        identity_file,
        known_hosts_path,
        true,
        Some(local_target.clone()),
        0,
        None,
    )
    .await?;

    let bound_port = tokio::time::timeout(
        Duration::from_secs(15),
        handle.tcpip_forward("127.0.0.1", u32::from(control_port)),
    )
    .await
    .with_context(|| {
        format!("Timeout esperando respuesta tcpip-forward de control para 127.0.0.1:{control_port}")
    })?
    .map_err(|e| {
        anyhow::anyhow!(
            "{}",
            tcpip_forward_rejected_message(
                &format!("127.0.0.1:{control_port}"),
                &e.to_string(),
                true
            )
        )
    })?;

    info!(
        ssh_host = %ssh_host,
        ssh_port = ssh_port,
        control_port = bound_port,
        local_listen = %local_target,
        "Canal de control SSH (-R, -N) conectado"
    );
    if let Some(tx) = ready_tx {
        let _ = tx.send(());
    }

    let mut disconnect_rx = disconnect_rx;
    let shutdown = shutdown_signal();
    tokio::pin!(shutdown);

    tokio::select! {
        _ = &mut shutdown => {
            let _ = handle.cancel_tcpip_forward("127.0.0.1", u32::from(control_port)).await;
            let _ = handle.disconnect(Disconnect::ByApplication, "tetherctl agent shutdown", "en").await;
            Ok(())
        }
        reason = &mut disconnect_rx => {
            let msg = reason.ok().flatten().unwrap_or_else(|| "Canal de control SSH cerrado".to_string());
            bail!("{msg}");
        }
    }
}

async fn run_local_forward(
    handle: Arc<client::Handle<TunnelHandler>>,
    profile: &ProfileConfig,
    mut disconnect_rx: oneshot::Receiver<Option<String>>,
) -> Result<()> {
    let listener = TcpListener::bind(&profile.local_bind)
        .await
        .with_context(|| {
            format!(
                "ExitOnForwardFailure: no se pudo enlazar el puerto local {}",
                profile.local_bind
            )
        })?;

    let (remote_host, remote_port) = parse_host_port(&profile.remote_bind)?;
    info!(
        local_bind = %profile.local_bind,
        remote_bind = %profile.remote_bind,
        "Túnel local (-L) activo"
    );

    let shutdown = shutdown_signal();
    tokio::pin!(shutdown);

    loop {
        tokio::select! {
            _ = &mut shutdown => {
                info!("Señal de cierre recibida; cerrando sesión SSH local");
                let _ = handle.disconnect(Disconnect::ByApplication, "tetherctl shutdown", "en").await;
                return Ok(());
            }
            reason = &mut disconnect_rx => {
                let msg = reason.ok().flatten().unwrap_or_else(|| "Sesión SSH cerrada".to_string());
                bail!("{msg}");
            }
            accepted = listener.accept() => {
                match accepted {
                    Ok((mut tcp_stream, peer_addr)) => {
                        let _ = tcp_stream.set_nodelay(true);
                        let handle_clone = Arc::clone(&handle);
                        let r_host = remote_host.clone();
                        tokio::spawn(async move {
                            if let Err(e) = proxy_local_connection(handle_clone, &mut tcp_stream, peer_addr, &r_host, remote_port).await {
                                debug!(error = %sanitize_text(&e.to_string()), "Conexión local finalizada con error");
                            }
                        });
                    }
                    Err(e) => {
                        bail!("Error aceptando conexión local: {}", sanitize_text(&e.to_string()));
                    }
                }
            }
        }
    }
}

async fn proxy_local_connection(
    handle: Arc<client::Handle<TunnelHandler>>,
    tcp_stream: &mut TcpStream,
    peer_addr: SocketAddr,
    remote_host: &str,
    remote_port: u16,
) -> Result<()> {
    let channel = handle
        .channel_open_direct_tcpip(
            remote_host,
            u32::from(remote_port),
            peer_addr.ip().to_string(),
            u32::from(peer_addr.port()),
        )
        .await
        .map_err(|e| anyhow::anyhow!("direct-tcpip fallido: {}", sanitize_text(&e.to_string())))?;

    let mut ssh_stream = channel.into_stream();
    copy_bidirectional(tcp_stream, &mut ssh_stream).await?;
    Ok(())
}

async fn run_reverse_forward_loop(
    handle: Arc<client::Handle<TunnelHandler>>,
    remote_host: &str,
    remote_port: u16,
    local_bind: &str,
    mut disconnect_rx: oneshot::Receiver<Option<String>>,
) -> Result<()> {
    let bound_port = tokio::time::timeout(
        Duration::from_secs(15),
        handle.tcpip_forward(remote_host, u32::from(remote_port)),
    )
    .await
    .with_context(|| {
        format!("Timeout esperando respuesta tcpip-forward para {remote_host}:{remote_port}")
    })?
    .map_err(|e| {
        anyhow::anyhow!(
            "{}",
            tcpip_forward_rejected_message(
                &format!("{remote_host}:{remote_port}"),
                &e.to_string(),
                false
            )
        )
    })?;

    info!(
        remote_bind = %format!("{remote_host}:{remote_port}"),
        remote_bound_port = bound_port,
        local_bind = %local_bind,
        "Túnel inverso (-R) activo"
    );

    let shutdown = shutdown_signal();
    tokio::pin!(shutdown);

    tokio::select! {
        _ = &mut shutdown => {
            info!("Señal de cierre recibida; cancelando forward inverso");
            let _ = handle.cancel_tcpip_forward(remote_host, u32::from(remote_port)).await;
            let _ = handle.disconnect(Disconnect::ByApplication, "tetherctl shutdown", "en").await;
            Ok(())
        }
        reason = &mut disconnect_rx => {
            let msg = reason.ok().flatten().unwrap_or_else(|| "Sesión SSH cerrada".to_string());
            bail!("{msg}");
        }
    }
}

/// Read the SSH protocol identification banner (`SSH-2.0-...`) without opening a session.
pub async fn probe_ssh_banner(host: &str, port: u16, timeout: Duration) -> Result<String> {
    let addr = format!("{}:{port}", fmt_host_for_ssh(host));
    let mut stream = tokio::time::timeout(timeout, TcpStream::connect(&addr))
        .await
        .with_context(|| format!("Timeout TCP hacia {addr}"))?
        .with_context(|| format!("Conexión rechazada en {addr}"))?;

    let mut buf = [0u8; 256];
    let n = tokio::time::timeout(timeout, stream.read(&mut buf))
        .await
        .with_context(|| format!("Timeout leyendo banner SSH de {addr}"))?
        .with_context(|| format!("Error leyendo banner SSH de {addr}"))?;

    let banner = String::from_utf8_lossy(&buf[..n])
        .lines()
        .next()
        .unwrap_or("")
        .trim()
        .to_string();
    if !banner.starts_with("SSH-") {
        bail!("Respuesta inesperada en {addr} (no es banner SSH): {}", sanitize_text(&banner));
    }
    Ok(sanitize_text(&banner))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostKeyCheckStatus {
    Known,
    New,
    KeyChanged { line: usize },
    Unreachable(String),
}

struct ProbeKeyHandler {
    ssh_host: String,
    ssh_port: u16,
    known_hosts_path: PathBuf,
    result: Arc<Mutex<Option<HostKeyCheckStatus>>>,
}

impl client::Handler for ProbeKeyHandler {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        server_public_key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let pubkey = server_public_key.public_key();
        let status = match check_known_hosts_path(
            &self.ssh_host,
            self.ssh_port,
            &pubkey,
            &self.known_hosts_path,
        ) {
            Ok(true) => HostKeyCheckStatus::Known,
            Ok(false) => HostKeyCheckStatus::New,
            Err(russh::keys::Error::KeyChanged { line }) => HostKeyCheckStatus::KeyChanged { line },
            Err(e) => HostKeyCheckStatus::Unreachable(sanitize_text(&e.to_string())),
        };
        if let Ok(mut guard) = self.result.lock() {
            *guard = Some(status);
        }
        // Always abort handshake after inspecting the host key.
        Ok(false)
    }
}

/// Inspect remote host key against `known_hosts` without modifying `known_hosts`.
pub async fn probe_host_key_status(
    ssh_host: &str,
    ssh_port: u16,
    known_hosts_path: &Path,
    timeout: Duration,
) -> HostKeyCheckStatus {
    let addr = format!("{}:{ssh_port}", fmt_host_for_ssh(ssh_host));
    let stream = match tokio::time::timeout(timeout, TcpStream::connect(&addr)).await {
        Ok(Ok(s)) => s,
        Ok(Err(e)) => return HostKeyCheckStatus::Unreachable(sanitize_text(&e.to_string())),
        Err(_) => return HostKeyCheckStatus::Unreachable(format!("Timeout hacia {addr}")),
    };

    let result = Arc::new(Mutex::new(None));
    let handler = ProbeKeyHandler {
        ssh_host: ssh_host.to_string(),
        ssh_port,
        known_hosts_path: known_hosts_path.to_path_buf(),
        result: Arc::clone(&result),
    };
    let config = Arc::new(build_russh_config());
    let _ = tokio::time::timeout(timeout, client::connect_stream(config, stream, handler)).await;

    result
        .lock()
        .ok()
        .and_then(|g| g.clone())
        .unwrap_or_else(|| HostKeyCheckStatus::Unreachable("No se completó kex SSH".to_string()))
}

fn configure_tcp_keepalive(stream: &TcpStream) {
    let _ = stream.set_nodelay(true);
    let sock_ref = SockRef::from(stream);
    let keepalive = TcpKeepalive::new()
        .with_time(Duration::from_secs(SERVER_ALIVE_INTERVAL_SECS))
        .with_interval(Duration::from_secs(SERVER_ALIVE_INTERVAL_SECS));
    if let Err(e) = sock_ref.set_tcp_keepalive(&keepalive) {
        debug!(error = %e, "No se pudo habilitar TCPKeepAlive a nivel de socket");
    }
}

fn tcpip_forward_rejected_message(bind: &str, detail: &str, is_control: bool) -> String {
    let role = if is_control {
        "tcpip-forward de control rechazado en"
    } else {
        "tcpip-forward rechazado para"
    };
    format!(
        "ExitOnForwardFailure: {role} {bind}: {} | Posibles causas: (1) sesión sshd zombi reteniendo el puerto en el VPS tras cambio Wi-Fi/Ethernet (verifica ClientAliveInterval 15 y ClientAliveCountMax 3 en sshd_config del VPS y revisa ss -tlnp), (2) doble supervisor local compitiendo por el puerto, o (3) AllowTcpForwarding/permitlisten en authorized_keys del VPS",
        sanitize_text(detail)
    )
}

fn normalize_connect_bind(bind: &str) -> Result<String> {
    let (host, port) = parse_host_port(bind)?;
    let connect_host = if host == "0.0.0.0" {
        "127.0.0.1".to_string()
    } else if host == "::" {
        "::1".to_string()
    } else {
        host
    };
    if connect_host.contains(':') {
        Ok(format!("[{connect_host}]:{port}"))
    } else {
        Ok(format!("{connect_host}:{port}"))
    }
}

async fn shutdown_signal() {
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
    use crate::config::SshBackend;

    fn sample_profile(mode: TunnelMode) -> ProfileConfig {
        ProfileConfig {
            mode,
            ssh_host: "203.0.113.10".to_string(),
            ssh_port: 2222,
            tunnel_port: None,
            tunnel_ports: vec![],
            ssh_user: "audit".to_string(),
            identity_file: Some("/tmp/test_ed25519".to_string()),
            local_bind: "127.0.0.1:8080".to_string(),
            remote_bind: "127.0.0.1:9000".to_string(),
            health_url: Some("http://127.0.0.1:8080/".to_string()),
            check_interval_secs: 20,
            max_failures: 3,
            backend: SshBackend::Openssh,
            known_hosts_file: Some("/tmp/known_hosts".to_string()),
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
        }
    }

    #[test]
    fn russh_config_enforces_mandatory_keepalive_and_jitter() {
        let cfg = build_russh_config();
        assert_eq!(
            cfg.keepalive_interval,
            Some(Duration::from_secs(SERVER_ALIVE_INTERVAL_SECS))
        );
        assert_eq!(cfg.keepalive_max, SERVER_ALIVE_COUNT_MAX);

        for _ in 0..20 {
            let iv = effective_keepalive_interval_secs(3);
            assert!((12..=18).contains(&iv));
        }
    }

    #[test]
    fn openssh_args_support_proxy_command_when_configured() {
        let mut p = sample_profile(TunnelMode::Local);
        p.proxy_command = Some("nc -X connect -x 127.0.0.1:3128 %h %p".to_string());
        let args = build_openssh_args(&p).unwrap();
        assert!(args.contains(&"ProxyCommand=nc -X connect -x 127.0.0.1:3128 %h %p".to_string()));
    }

    #[test]
    fn openssh_args_enforce_mandatory_security_and_keepalive_options() {
        let local = build_openssh_args(&sample_profile(TunnelMode::Local)).unwrap();
        assert!(local.contains(&"-N".to_string()));
        assert!(local.contains(&"ServerAliveInterval=15".to_string()));
        assert!(local.contains(&"ServerAliveCountMax=3".to_string()));
        assert!(local.contains(&"TCPKeepAlive=yes".to_string()));
        assert!(local.contains(&"ExitOnForwardFailure=yes".to_string()));
        assert!(local.contains(&"StrictHostKeyChecking=accept-new".to_string()));
        assert!(local.contains(&"PasswordAuthentication=no".to_string()));
        assert!(local.contains(&"-L".to_string()));
        assert!(local.contains(&"127.0.0.1:8080:127.0.0.1:9000".to_string()));
        assert_eq!(local.last().unwrap(), "audit@203.0.113.10");

        let mut agent_prof = sample_profile(TunnelMode::Reverse);
        agent_prof.identity_file = None;
        let reverse = build_openssh_args(&agent_prof).unwrap();
        assert!(reverse.contains(&"-R".to_string()));
        assert!(!reverse.contains(&"-i".to_string()));
        assert!(!reverse.contains(&"IdentitiesOnly=yes".to_string()));
        assert!(reverse.contains(&"127.0.0.1:9000:127.0.0.1:8080".to_string()));

        let mut host_rev = sample_profile(TunnelMode::Reverse);
        host_rev.local_bind = "eliseo.defensoria.gov.co:80".to_string();
        let host_args = build_openssh_args(&host_rev).unwrap();
        assert!(host_args.contains(&"127.0.0.1:9000:eliseo.defensoria.gov.co:80".to_string()));
        assert_eq!(
            normalize_connect_bind("eliseo.defensoria.gov.co:80").unwrap(),
            "eliseo.defensoria.gov.co:80"
        );
    }

    #[tokio::test]
    async fn select_reachable_tunnel_port_picks_first_open_fallback() {
        let closed_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let closed_port = closed_listener.local_addr().unwrap().port();
        drop(closed_listener);

        let open_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let open_port = open_listener.local_addr().unwrap().port();

        let (chosen, ok) = select_reachable_tunnel_port(
            "127.0.0.1",
            &[closed_port, open_port],
            Duration::from_millis(500),
        )
        .await;
        assert!(ok);
        assert_eq!(chosen, open_port);
    }

    #[test]
    fn tcpip_forward_rejected_message_explains_vps_zombie_and_keepalive() {
        let msg = tcpip_forward_rejected_message("127.0.0.1:9000", "The request was rejected", false);
        assert!(msg.contains("ExitOnForwardFailure"));
        assert!(msg.contains("127.0.0.1:9000"));
        assert!(msg.contains("ClientAliveInterval 15"));
        assert!(msg.contains("ClientAliveCountMax 3"));
    }
}
