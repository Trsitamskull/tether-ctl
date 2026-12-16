use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use russh::client::{self, ChannelOpenHandle, DisconnectReason, Msg, Session};
use russh::keys::known_hosts::{check_known_hosts_path, learn_known_hosts_path};
use russh::keys::{PrivateKeyWithHashAlg, PublicKeyOrCertificate, load_secret_key};
use russh::{Channel, ChannelOpenFailure, Disconnect};
use socket2::{SockRef, TcpKeepalive};
use tokio::io::copy_bidirectional;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use tracing::{debug, info, warn};

use crate::config::{ProfileConfig, TunnelMode, parse_host_port};
use crate::health::sanitize_text;

pub const SERVER_ALIVE_INTERVAL_SECS: u64 = 15;
pub const SERVER_ALIVE_COUNT_MAX: usize = 3;

/// Build the `russh::client::Config` enforcing `ServerAliveInterval=15` and `ServerAliveCountMax=3`.
pub fn build_russh_config() -> client::Config {
    client::Config {
        keepalive_interval: Some(Duration::from_secs(SERVER_ALIVE_INTERVAL_SECS)),
        keepalive_max: SERVER_ALIVE_COUNT_MAX,
        ..Default::default()
    }
}

/// Build the exact OpenSSH CLI arguments for fallback mode, enforcing `-N` (no remote shell/command),
/// key-only auth, keepalives, `ExitOnForwardFailure=yes`, and `StrictHostKeyChecking=accept-new`.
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

    Ok(vec![
        "-N".to_string(),
        "-T".to_string(),
        "-o".to_string(),
        "BatchMode=yes".to_string(),
        "-o".to_string(),
        "PasswordAuthentication=no".to_string(),
        "-o".to_string(),
        "KbdInteractiveAuthentication=no".to_string(),
        "-o".to_string(),
        "IdentitiesOnly=yes".to_string(),
        "-o".to_string(),
        format!("ServerAliveInterval={SERVER_ALIVE_INTERVAL_SECS}"),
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
        "-i".to_string(),
        identity.to_string_lossy().into_owned(),
        "-p".to_string(),
        profile.ssh_port.to_string(),
        forward_flag.to_string(),
        forward_spec,
        format!("{}@{}", profile.ssh_user, profile.ssh_host),
    ])
}

fn fmt_host_for_ssh(host: &str) -> String {
    if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]")
    } else {
        host.to_string()
    }
}

struct TunnelHandler {
    ssh_host: String,
    ssh_port: u16,
    known_hosts_path: PathBuf,
    mode: TunnelMode,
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
        if self.mode != TunnelMode::Reverse {
            warn!("Canal forwarded-tcpip rechazado en modo local");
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

/// Run a single SSH tunnel session using `russh` (`-N` semantics: no shell, no remote exec).
/// Returns when the session disconnects or a shutdown signal is received.
pub async fn run_russh_tunnel(profile: &ProfileConfig) -> Result<()> {
    let identity_path = profile.expanded_identity_file()?;
    if !identity_path.exists() {
        bail!(
            "Archivo de identidad SSH no encontrado: {}",
            identity_path.display()
        );
    }

    let key = load_secret_key(&identity_path, None).with_context(|| {
        format!(
            "No se pudo cargar la llave privada SSH en {} (asegúrate de usar llave sin passphrase o agente)",
            identity_path.display()
        )
    })?;

    let known_hosts_path = profile.expanded_known_hosts()?;
    let config = Arc::new(build_russh_config());

    let ssh_target = format!("{}:{}", fmt_host_for_ssh(&profile.ssh_host), profile.ssh_port);
    let tcp_stream = tokio::time::timeout(Duration::from_secs(15), TcpStream::connect(&ssh_target))
        .await
        .with_context(|| format!("Timeout conectando por TCP a {ssh_target}"))?
        .with_context(|| format!("No se pudo conectar por TCP a {ssh_target}"))?;
    configure_tcp_keepalive(&tcp_stream);

    let (disconnect_tx, disconnect_rx) = oneshot::channel();
    let local_target = match profile.mode {
        TunnelMode::Reverse => Some(normalize_connect_bind(&profile.local_bind)?),
        TunnelMode::Local => None,
    };

    let handler = TunnelHandler {
        ssh_host: profile.ssh_host.clone(),
        ssh_port: profile.ssh_port,
        known_hosts_path,
        mode: profile.mode,
        local_target,
        disconnect_tx: Some(disconnect_tx),
    };

    let mut handle = client::connect_stream(config, tcp_stream, handler)
        .await
        .map_err(|e| anyhow::anyhow!("Handshake SSH fallido: {}", sanitize_text(&e.to_string())))?;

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
        .authenticate_publickey(&profile.ssh_user, auth_key)
        .await
        .map_err(|e| {
            anyhow::anyhow!(
                "Error autenticando por llave pública: {}",
                sanitize_text(&e.to_string())
            )
        })?;

    if !auth_res.success() {
        bail!(
            "Autenticación por llave pública rechazada para {}@{}",
            profile.ssh_user,
            profile.ssh_host
        );
    }

    info!(
        mode = %profile.mode,
        ssh_host = %profile.ssh_host,
        ssh_port = profile.ssh_port,
        local_bind = %profile.local_bind,
        remote_bind = %profile.remote_bind,
        "Sesión SSH autenticada (-N, sin shell)"
    );

    let handle = Arc::new(handle);

    match profile.mode {
        TunnelMode::Local => run_local_forward(handle, profile, disconnect_rx).await,
        TunnelMode::Reverse => run_reverse_forward(handle, profile, disconnect_rx).await,
    }
}

async fn run_local_forward(
    handle: Arc<client::Handle<TunnelHandler>>,
    profile: &ProfileConfig,
    mut disconnect_rx: oneshot::Receiver<Option<String>>,
) -> Result<()> {
    // ExitOnForwardFailure=yes: fail immediately if local port cannot be bound.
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

async fn run_reverse_forward(
    handle: Arc<client::Handle<TunnelHandler>>,
    profile: &ProfileConfig,
    mut disconnect_rx: oneshot::Receiver<Option<String>>,
) -> Result<()> {
    let (remote_host, remote_port) = parse_host_port(&profile.remote_bind)?;
    // ExitOnForwardFailure=yes: request remote port forwarding and fail immediately if denied.
    let bound_port = handle
        .tcpip_forward(&remote_host, u32::from(remote_port))
        .await
        .map_err(|e| {
            anyhow::anyhow!(
                "ExitOnForwardFailure: tcpip-forward rechazado para {}: {}",
                profile.remote_bind,
                sanitize_text(&e.to_string())
            )
        })?;

    info!(
        remote_bind = %profile.remote_bind,
        remote_bound_port = bound_port,
        local_bind = %profile.local_bind,
        "Túnel inverso (-R) activo"
    );

    let shutdown = shutdown_signal();
    tokio::pin!(shutdown);

    tokio::select! {
        _ = &mut shutdown => {
            info!("Señal de cierre recibida; cancelando forward inverso");
            let _ = handle.cancel_tcpip_forward(&remote_host, u32::from(remote_port)).await;
            let _ = handle.disconnect(Disconnect::ByApplication, "tetherctl shutdown", "en").await;
            Ok(())
        }
        reason = &mut disconnect_rx => {
            let msg = reason.ok().flatten().unwrap_or_else(|| "Sesión SSH cerrada".to_string());
            bail!("{msg}");
        }
    }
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
            ssh_user: "audit".to_string(),
            identity_file: "/tmp/test_ed25519".to_string(),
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
        }
    }

    #[test]
    fn russh_config_enforces_mandatory_keepalive() {
        let cfg = build_russh_config();
        assert_eq!(
            cfg.keepalive_interval,
            Some(Duration::from_secs(SERVER_ALIVE_INTERVAL_SECS))
        );
        assert_eq!(cfg.keepalive_max, SERVER_ALIVE_COUNT_MAX);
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

        let reverse = build_openssh_args(&sample_profile(TunnelMode::Reverse)).unwrap();
        assert!(reverse.contains(&"-R".to_string()));
        assert!(reverse.contains(&"127.0.0.1:9000:127.0.0.1:8080".to_string()));
        assert_eq!(reverse.last().unwrap(), "audit@203.0.113.10");
    }
}
