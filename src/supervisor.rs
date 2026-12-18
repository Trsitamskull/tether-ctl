use std::collections::VecDeque;
use std::fs::{self, File, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Context, Result, bail};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};
use tracing::{info, warn};

use crate::cloud::CloudStateStore;
use crate::config::{Config, ProfileConfig, SshBackend, TunnelMode, parse_host_port};
use crate::health::{HealthResult, check_health, check_tcp_port, sanitize_text};
use crate::ssh::{
    self, HostKeyCheckStatus, connect_russh_session, open_direct_tcpip_channel, probe_host_key_status,
    probe_ssh_banner, select_reachable_tunnel_port,
};

const BACKOFF_STEPS_SECS: [u64; 5] = [3, 5, 10, 20, 30];
const WATCHDOG_TCP_INTERVAL_SECS: u64 = 20;
const MAX_RECENT_ERRORS: usize = 20;
const MAX_LATENCY_HISTORY: usize = 60;
const HEALTHY_RESET_SECS: u64 = 60;
const MAX_LOG_FILE_BYTES: u64 = 5 * 1024 * 1024;
const MAX_LOG_ROTATIONS: usize = 3;

/// Exponential backoff sequence: 3s, 5s, 10s, 20s, capped at 30s, with ±20% jitter.
#[derive(Debug, Default, Clone)]
pub struct BackoffSchedule {
    attempt: usize,
}

impl BackoffSchedule {
    pub fn new() -> Self {
        Self { attempt: 0 }
    }

    pub fn next_base_delay_secs(&mut self) -> u64 {
        let idx = self.attempt.min(BACKOFF_STEPS_SECS.len() - 1);
        let secs = BACKOFF_STEPS_SECS[idx];
        if self.attempt + 1 < BACKOFF_STEPS_SECS.len() {
            self.attempt += 1;
        }
        secs
    }

    pub fn next_delay(&mut self) -> Duration {
        let base_secs = self.next_base_delay_secs();
        apply_backoff_jitter(base_secs, fast_entropy_u64())
    }

    pub fn reset(&mut self) {
        self.attempt = 0;
    }
}

/// Apply ±20% jitter around `base_secs`.
pub fn apply_backoff_jitter(base_secs: u64, random_bits: u64) -> Duration {
    let base_ms = base_secs.saturating_mul(1000);
    let max_delta = base_ms / 5; // 20%
    if max_delta == 0 {
        return Duration::from_millis(base_ms);
    }
    let span = max_delta * 2 + 1;
    let offset = random_bits % span;
    let jittered_ms = base_ms - max_delta + offset;
    Duration::from_millis(jittered_ms)
}

/// Lightweight SplitMix64 entropy source (time nanos + PID + atomic counter) for jitter.
pub fn fast_entropy_u64() -> u64 {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let nanos = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let seq = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let mut z = nanos ^ ((std::process::id() as u64) << 32) ^ seq.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// Lifecycle state of a supervised tunnel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TunnelState {
    Running,
    Reconnecting,
    Stopped,
}

impl std::fmt::Display for TunnelState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TunnelState::Running => write!(f, "running"),
            TunnelState::Reconnecting => write!(f, "reconnecting"),
            TunnelState::Stopped => write!(f, "stopped"),
        }
    }
}

/// Sanitized error entry recorded by the supervisor (with optional sanitized stderr tail).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SanitizedError {
    pub timestamp: DateTime<Utc>,
    pub message: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stderr_tail: Vec<String>,
}

/// Persistent runtime snapshot for a tunnel profile, read by `status`, `tui`, `agent`, and `report`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProfileRuntimeState {
    pub profile: String,
    pub mode: TunnelMode,
    pub local_bind: String,
    pub remote_bind: String,
    pub ssh_host: String,
    pub ssh_port: u16,
    #[serde(default)]
    pub active_tunnel_port: Option<u16>,
    #[serde(default)]
    pub control_channel_connected: bool,
    #[serde(default)]
    pub remote_endpoint_name: Option<String>,
    pub state: TunnelState,
    pub supervisor_pid: Option<u32>,
    pub tunnel_pid: Option<u32>,
    pub started_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub session_ended_at: Option<DateTime<Utc>>,
    pub updated_at: DateTime<Utc>,
    pub restart_count: u64,
    pub consecutive_failures: u32,
    pub last_health: Option<HealthResult>,
    #[serde(default)]
    pub latency_history: Vec<u64>,
    pub recent_errors: Vec<SanitizedError>,
}

impl ProfileRuntimeState {
    pub fn uptime_secs(&self, now: DateTime<Utc>) -> Option<u64> {
        if self.state == TunnelState::Stopped {
            return None;
        }
        let started = self.started_at?;
        let secs = now.signed_duration_since(started).num_seconds();
        Some(secs.max(0) as u64)
    }

    pub fn push_error(&mut self, msg: String) {
        self.push_error_with_stderr(msg, Vec::new());
    }

    pub fn push_error_with_stderr(&mut self, msg: String, stderr_tail: Vec<String>) {
        let clean = sanitize_text(msg.trim());
        let tail: Vec<String> = stderr_tail
            .into_iter()
            .map(|l| sanitize_text(l.trim()))
            .filter(|l| !l.is_empty())
            .collect();
        let bounded_tail = if tail.len() > MAX_RECENT_ERRORS {
            tail[tail.len() - MAX_RECENT_ERRORS..].to_vec()
        } else {
            tail
        };
        if clean.is_empty() && bounded_tail.is_empty() {
            return;
        }
        self.recent_errors.push(SanitizedError {
            timestamp: Utc::now(),
            message: clean,
            stderr_tail: bounded_tail,
        });
        if self.recent_errors.len() > MAX_RECENT_ERRORS {
            let drain_count = self.recent_errors.len() - MAX_RECENT_ERRORS;
            self.recent_errors.drain(0..drain_count);
        }
    }

    pub fn record_external_error(&mut self, msg: String) {
        self.push_error(msg);
        self.updated_at = Utc::now();
    }

    pub fn push_latency(&mut self, latency_ms: u64) {
        self.latency_history.push(latency_ms);
        if self.latency_history.len() > MAX_LATENCY_HISTORY {
            let drain = self.latency_history.len() - MAX_LATENCY_HISTORY;
            self.latency_history.drain(0..drain);
        }
    }
}

/// Resolve base local data directory (`TETHER_DATA_DIR`, legacy `TETHER_STATE_DIR`, or OS local data dir).
pub fn resolve_base_data_dir() -> PathBuf {
    if let Ok(custom) = std::env::var("TETHER_DATA_DIR")
        && !custom.trim().is_empty()
    {
        return PathBuf::from(custom);
    }
    if let Ok(custom) = std::env::var("TETHER_STATE_DIR")
        && !custom.trim().is_empty()
    {
        return PathBuf::from(custom);
    }
    dirs::data_local_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("tetherctl")
}

/// Active directory for runtime state JSONs, `audit.log`, and `diag/` snapshots.
pub fn default_state_dir() -> PathBuf {
    if let Ok(custom) = std::env::var("TETHER_DATA_DIR")
        && !custom.trim().is_empty()
    {
        return PathBuf::from(custom).join("state");
    }
    if let Ok(custom) = std::env::var("TETHER_STATE_DIR")
        && !custom.trim().is_empty()
    {
        return PathBuf::from(custom);
    }
    resolve_base_data_dir().join("state")
}

/// Path to the active rotating log file read by the TUI and long-running daemons.
pub fn log_file_path() -> PathBuf {
    if let Ok(custom) = std::env::var("TETHER_LOG_DIR")
        && !custom.trim().is_empty()
    {
        return PathBuf::from(custom).join("tetherctl.log");
    }
    resolve_base_data_dir().join("logs").join("tetherctl.log")
}

/// Sanitize a profile name so it is safe to embed in filenames across Linux and Windows.
pub fn sanitize_profile_filename(profile: &str) -> String {
    profile
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// Size-rotating file writer (5 MiB per file, up to 3 rotations) for months-long operation.
#[derive(Clone)]
pub struct RotatingLogWriter {
    inner: Arc<Mutex<RotatingLogInner>>,
}

struct RotatingLogInner {
    path: PathBuf,
    max_bytes: u64,
    max_rotations: usize,
    file: Option<File>,
    current_size: u64,
}

impl RotatingLogWriter {
    pub fn open_default() -> Self {
        Self::new(log_file_path(), MAX_LOG_FILE_BYTES, MAX_LOG_ROTATIONS)
    }

    pub fn new(path: PathBuf, max_bytes: u64, max_rotations: usize) -> Self {
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let current_size = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        let file = OpenOptions::new().create(true).append(true).open(&path).ok();
        Self {
            inner: Arc::new(Mutex::new(RotatingLogInner {
                path,
                max_bytes,
                max_rotations,
                file,
                current_size,
            })),
        }
    }

    pub fn make_writer(&self) -> RotatingLogHandle {
        RotatingLogHandle {
            writer: self.clone(),
        }
    }

    fn write_bytes(&self, buf: &[u8]) -> std::io::Result<usize> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| std::io::Error::other("log mutex poisoned"))?;
        if guard.current_size + buf.len() as u64 > guard.max_bytes {
            guard.rotate();
        }
        if guard.file.is_none() {
            if let Some(parent) = guard.path.parent() {
                let _ = fs::create_dir_all(parent);
            }
            guard.file = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&guard.path)
                .ok();
        }
        if let Some(ref mut file) = guard.file {
            file.write_all(buf)?;
            guard.current_size += buf.len() as u64;
        }
        Ok(buf.len())
    }
}

impl RotatingLogInner {
    fn rotate(&mut self) {
        self.file = None;
        for idx in (1..=self.max_rotations).rev() {
            let src = if idx == 1 {
                self.path.clone()
            } else {
                PathBuf::from(format!("{}.{}", self.path.display(), idx - 1))
            };
            let dst = PathBuf::from(format!("{}.{}", self.path.display(), idx));
            if src.exists() {
                let _ = fs::rename(&src, &dst);
            }
        }
        self.file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&self.path)
            .ok();
        self.current_size = 0;
    }
}

pub struct RotatingLogHandle {
    writer: RotatingLogWriter,
}

impl std::io::Write for RotatingLogHandle {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.writer.write_bytes(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for RotatingLogWriter {
    type Writer = RotatingLogHandle;

    fn make_writer(&'a self) -> Self::Writer {
        RotatingLogWriter::make_writer(self)
    }
}

/// Read the last `max_lines` sanitized lines from the rotating log file.
pub fn read_recent_log_lines(max_lines: usize) -> Vec<String> {
    let path = log_file_path();
    let Ok(content) = fs::read_to_string(path) else {
        return Vec::new();
    };
    let all: Vec<String> = content.lines().map(sanitize_text).collect();
    if all.len() <= max_lines {
        all
    } else {
        all[all.len() - max_lines..].to_vec()
    }
}

/// File-backed cross-platform runtime state store.
#[derive(Debug, Clone)]
pub struct StateStore {
    dir: PathBuf,
}

impl StateStore {
    pub fn default_store() -> Self {
        Self {
            dir: default_state_dir(),
        }
    }

    pub fn with_dir(dir: PathBuf) -> Self {
        Self { dir }
    }

    fn state_path(&self, profile: &str) -> PathBuf {
        let safe_name = sanitize_profile_filename(profile);
        self.dir.join(format!("{safe_name}.json"))
    }

    pub fn lock_path(&self, profile: &str) -> PathBuf {
        let safe_name = sanitize_profile_filename(profile);
        self.dir.join(format!("{safe_name}.lock"))
    }

    pub fn save_state(&self, state: &ProfileRuntimeState) -> Result<()> {
        fs::create_dir_all(&self.dir).with_context(|| {
            format!(
                "No se pudo crear el directorio de estado {}",
                self.dir.display()
            )
        })?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&self.dir, fs::Permissions::from_mode(0o700));
        }

        let target = self.state_path(&state.profile);
        let tmp = target.with_extension("json.tmp");
        let payload = serde_json::to_string_pretty(state)?;
        fs::write(&tmp, payload)?;

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
        }

        #[cfg(windows)]
        if target.exists() {
            let _ = fs::remove_file(&target);
        }
        fs::rename(&tmp, &target).with_context(|| {
            format!(
                "No se pudo persistir el estado en {}",
                target.display()
            )
        })?;
        Ok(())
    }

    pub fn load_state(&self, profile: &str) -> Option<ProfileRuntimeState> {
        let path = self.state_path(profile);
        let raw = fs::read_to_string(path).ok()?;
        let parsed: ProfileRuntimeState = serde_json::from_str(&raw).ok()?;
        Some(effective_state(parsed))
    }
}

/// Reconcile persisted state against live OS processes so stale crashes show `stopped`.
pub fn effective_state(mut state: ProfileRuntimeState) -> ProfileRuntimeState {
    if state.state != TunnelState::Stopped {
        let alive = state.supervisor_pid.is_some_and(is_pid_alive);
        if !alive {
            state.state = TunnelState::Stopped;
            state.tunnel_pid = None;
        }
    }
    state
}

/// Check whether `pid` is currently alive on Linux or Windows.
pub fn is_pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }

    #[cfg(target_os = "linux")]
    {
        let stat_path = format!("/proc/{pid}/stat");
        match fs::read_to_string(stat_path) {
            Ok(content) => {
                if let Some(rparen) = content.rfind(')') {
                    let state_char = content[rparen + 1..].trim_start().chars().next();
                    !matches!(state_char, Some('Z' | 'X'))
                } else {
                    true
                }
            }
            Err(_) => false,
        }
    }

    #[cfg(all(unix, not(target_os = "linux")))]
    {
        Path::new(&format!("/proc/{pid}")).exists()
    }

    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
        use windows_sys::Win32::System::Threading::{
            GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        };
        unsafe {
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if handle.is_null() {
                return false;
            }
            let mut exit_code: u32 = 0;
            let ok = GetExitCodeProcess(handle, &mut exit_code);
            let _ = CloseHandle(handle);
            ok != 0 && exit_code == STILL_ACTIVE as u32
        }
    }
}

/// Terminate a running OS process by PID (cross-platform).
pub fn terminate_pid(pid: u32) -> Result<()> {
    if !is_pid_alive(pid) {
        return Ok(());
    }
    #[cfg(unix)]
    {
        let status = std::process::Command::new("kill")
            .args(["-TERM", &pid.to_string()])
            .status()
            .with_context(|| format!("No se pudo enviar SIGTERM a PID {pid}"))?;
        if !status.success() && is_pid_alive(pid) {
            let _ = std::process::Command::new("kill")
                .args(["-KILL", &pid.to_string()])
                .status();
        }
    }
    #[cfg(windows)]
    {
        let _ = std::process::Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .output();
    }
    Ok(())
}

/// Spawn a detached background supervisor (`tetherctl --config <cfg> up --profile <p>`).
pub fn spawn_detached_supervisor(config_path: &Path, profile_name: &str) -> Result<u32> {
    let store = StateStore::default_store();
    if let Some(existing) = store.load_state(profile_name)
        && existing.state != TunnelState::Stopped
        && existing.supervisor_pid.is_some_and(is_pid_alive)
    {
        return Ok(existing.supervisor_pid.unwrap_or_default());
    }

    let abs_config = fs::canonicalize(config_path).unwrap_or_else(|_| config_path.to_path_buf());
    let exe = std::env::current_exe().context("No se pudo resolver el binario tetherctl")?;

    let mut cmd = std::process::Command::new(exe);
    cmd.arg("--config")
        .arg(&abs_config)
        .arg("up")
        .arg("--profile")
        .arg(profile_name)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        cmd.creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS);
    }

    let child = cmd
        .spawn()
        .context("No se pudo lanzar el supervisor en segundo plano")?;
    Ok(child.id())
}

/// Stop a running supervisor and tunnel child process for `profile_name` and mark `Stopped`.
pub fn stop_profile_tunnel(profile_name: &str) -> Result<bool> {
    let store = StateStore::default_store();
    let Some(mut state) = store.load_state(profile_name) else {
        return Ok(false);
    };

    let mut stopped_any = false;
    if let Some(tpid) = state.tunnel_pid
        && is_pid_alive(tpid)
    {
        terminate_pid(tpid)?;
        stopped_any = true;
    }
    if let Some(spid) = state.supervisor_pid
        && is_pid_alive(spid)
    {
        terminate_pid(spid)?;
        stopped_any = true;
    }

    for _ in 0..10 {
        let sup_alive = state.supervisor_pid.is_some_and(is_pid_alive);
        let tun_alive = state.tunnel_pid.is_some_and(is_pid_alive);
        if !sup_alive && !tun_alive {
            break;
        }
        std::thread::sleep(Duration::from_millis(150));
    }

    mark_stopped(&store, &mut state);
    Ok(stopped_any)
}

/// Resolve `ssh_host = "auto"` and fallback `tunnel_ports` using live cloud state and TCP reachability.
pub async fn resolve_effective_profile(
    profile_name: &str,
    profile: &ProfileConfig,
) -> Result<ProfileConfig> {
    let cloud_store = CloudStateStore::default_store();
    let cloud_state = cloud_store.load_state(profile_name);

    let (host, candidate_ports) = if profile.ssh_host.trim().eq_ignore_ascii_case("auto") {
        let Some(cs) = cloud_state else {
            bail!(
                "El perfil '{profile_name}' usa ssh_host = \"auto\" pero no hay instancia cloud activa. Ejecuta 'tetherctl cloud create --profile {profile_name}' o 'tetherctl session start --profile {profile_name}'."
            );
        };
        if cs.ip.trim().is_empty() || cs.ip == "0.0.0.0" {
            bail!("La instancia cloud de '{profile_name}' aún no tiene IP pública válida.");
        }
        let mut ports = profile.effective_tunnel_ports();
        if !ports.contains(&cs.tunnel_port) {
            ports.insert(0, cs.tunnel_port);
        }
        (cs.ip, ports)
    } else {
        let mut ports = profile.effective_tunnel_ports();
        if ports.is_empty() {
            ports.push(profile.ssh_port);
        }
        (profile.ssh_host.clone(), ports)
    };

    let (selected_port, _) = if candidate_ports.len() > 1 {
        select_reachable_tunnel_port(&host, &candidate_ports, Duration::from_secs(2)).await
    } else {
        (candidate_ports[0], true)
    };

    Ok(profile.with_ssh_override(host, selected_port))
}

/// Format seconds into `Xd Xh Xm Xs` or `Xh Xm Xs`.
pub fn format_duration(secs: u64) -> String {
    let days = secs / 86_400;
    let hours = (secs % 86_400) / 3_600;
    let mins = (secs % 3_600) / 60;
    let rem = secs % 60;
    if days > 0 {
        format!("{days}d {hours}h {mins}m {rem}s")
    } else if hours > 0 {
        format!("{hours}h {mins}m {rem}s")
    } else if mins > 0 {
        format!("{mins}m {rem}s")
    } else {
        format!("{rem}s")
    }
}

/// Check if another live supervisor process already owns `profile_name`.
fn check_existing_live_supervisor(
    store: &StateStore,
    profile_name: &str,
    current_pid: u32,
) -> Option<u32> {
    let existing = store.load_state(profile_name)?;
    if existing.state == TunnelState::Stopped {
        return None;
    }
    let pid = existing.supervisor_pid?;
    if pid != current_pid && is_pid_alive(pid) {
        Some(pid)
    } else {
        None
    }
}

/// Return true if a sanitized worker stderr line indicates an actionable failure or warning.
fn is_actionable_stderr_line(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    const PATTERNS: &[&str] = &[
        "error",
        "warn",
        "failed",
        "permission denied",
        "rechazado",
        "rejected",
        "exitonforwardfailure",
        "caused by",
        "timeout",
        "refused",
        "no such file",
        "host key",
        "mitm",
    ];
    PATTERNS.iter().any(|pat| lower.contains(pat))
}

/// Atomic PID lockfile (`state/<perfil>.lock`) preventing duplicate supervisors for the same profile.
#[derive(Debug)]
pub struct SupervisorLock {
    path: PathBuf,
    owner_pid: u32,
}

impl SupervisorLock {
    pub fn acquire(store: &StateStore, profile_name: &str, current_pid: u32) -> Result<Option<Self>> {
        fs::create_dir_all(&store.dir).with_context(|| {
            format!(
                "No se pudo crear el directorio de estado {}",
                store.dir.display()
            )
        })?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&store.dir, fs::Permissions::from_mode(0o700));
        }

        let lock_path = store.lock_path(profile_name);
        if let Ok(raw) = fs::read_to_string(&lock_path) {
            if let Ok(pid) = raw.trim().parse::<u32>()
                && pid != current_pid
                && is_pid_alive(pid)
            {
                return Ok(None);
            }
            let _ = fs::remove_file(&lock_path);
        }

        if check_existing_live_supervisor(store, profile_name, current_pid).is_some() {
            return Ok(None);
        }

        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&lock_path)
        {
            Ok(mut f) => {
                use std::io::Write as _;
                let _ = writeln!(f, "{current_pid}");
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = fs::set_permissions(&lock_path, fs::Permissions::from_mode(0o600));
                }
                Ok(Some(Self {
                    path: lock_path,
                    owner_pid: current_pid,
                }))
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(None),
            Err(e) => Err(e).with_context(|| {
                format!("No se pudo crear lockfile {}", lock_path.display())
            }),
        }
    }
}

impl Drop for SupervisorLock {
    fn drop(&mut self) {
        if let Ok(raw) = fs::read_to_string(&self.path)
            && raw.trim().parse::<u32>().ok() == Some(self.owner_pid)
        {
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// Effective `control_channel_connected` reading `state/agent.json` as source of truth/fallback.
pub fn effective_control_channel_connected(
    state: &ProfileRuntimeState,
    agent_state: Option<&crate::agent::AgentRuntimeState>,
) -> bool {
    match agent_state {
        Some(a) => a.connected,
        None => state.control_channel_connected,
    }
}

fn current_agent_control_connected() -> bool {
    crate::agent::AgentStateStore::default_store()
        .load_state()
        .is_some_and(|a| a.connected)
}

/// Supervise a tunnel profile with exponential backoff (3s..30s), zombie-tunnel watchdog,
/// suspend/wake detection, port fallback tracking, and clean shutdown handling.
pub async fn run_supervisor(
    config_path: &Path,
    profile_name: &str,
    profile: &ProfileConfig,
) -> Result<()> {
    let store = StateStore::default_store();
    let Some(_lock) = SupervisorLock::acquire(&store, profile_name, std::process::id())? else {
        warn!(
            profile = %profile_name,
            "Ya existe un supervisor activo para este perfil; saliendo sin duplicar instancia (código 0)"
        );
        return Ok(());
    };

    let effective_profile = resolve_effective_profile(profile_name, profile).await?;
    let abs_config = fs::canonicalize(config_path).unwrap_or_else(|_| config_path.to_path_buf());
    let mut backoff = BackoffSchedule::new();

    let mut state = ProfileRuntimeState {
        profile: profile_name.to_string(),
        mode: effective_profile.mode,
        local_bind: effective_profile.local_bind.clone(),
        remote_bind: effective_profile.remote_bind.clone(),
        ssh_host: effective_profile.ssh_host.clone(),
        ssh_port: effective_profile.ssh_port,
        active_tunnel_port: Some(effective_profile.ssh_port),
        control_channel_connected: current_agent_control_connected(),
        remote_endpoint_name: effective_profile.remote_agent.clone(),
        state: TunnelState::Reconnecting,
        supervisor_pid: Some(std::process::id()),
        tunnel_pid: None,
        started_at: None,
        session_ended_at: None,
        updated_at: Utc::now(),
        restart_count: 0,
        consecutive_failures: 0,
        last_health: None,
        latency_history: Vec::new(),
        recent_errors: Vec::new(),
    };
    let _ = store.save_state(&state);

    let diag_cfg = Config::load(&abs_config)
        .map(|c| c.diag)
        .unwrap_or_default();
    let mut last_diag_at: Option<Instant> = None;
    let mut first_attempt = true;

    let shutdown = supervisor_shutdown_signal();
    tokio::pin!(shutdown);

    loop {
        let attempt_reason = if first_attempt { "boot" } else { "fail" };
        first_attempt = false;
        let active_profile = resolve_effective_profile(profile_name, profile)
            .await
            .unwrap_or_else(|_| effective_profile.clone());
        state.ssh_host = active_profile.ssh_host.clone();
        state.ssh_port = active_profile.ssh_port;
        state.active_tunnel_port = Some(active_profile.ssh_port);

        let mut child = match spawn_tunnel_child(&abs_config, profile_name, &active_profile) {
            Ok(c) => c,
            Err(e) => {
                let err_msg = sanitize_text(&format!("Error al lanzar túnel: {e:#}"));
                warn!(profile = %profile_name, error = %err_msg, "Fallo al iniciar proceso hijo");
                state.state = TunnelState::Reconnecting;
                state.tunnel_pid = None;
                state.restart_count += 1;
                state.control_channel_connected = current_agent_control_connected();
                state.updated_at = Utc::now();
                state.push_error(err_msg);
                let _ = store.save_state(&state);
                maybe_spawn_diag_snapshot(
                    &diag_cfg,
                    &abs_config,
                    profile_name,
                    attempt_reason,
                    &mut last_diag_at,
                );

                let delay = backoff.next_delay();
                info!(profile = %profile_name, delay_secs = delay.as_secs(), "Reintentando tras backoff");
                tokio::select! {
                    _ = &mut shutdown => {
                        mark_stopped(&store, &mut state);
                        return Ok(());
                    }
                    _ = tokio::time::sleep(delay) => continue,
                }
            }
        };

        let child_pid = child.id();
        let (err_tx, mut err_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
        let stderr_task = child.stderr.take().map(|stderr| {
            tokio::spawn(async move {
                let mut lines = BufReader::new(stderr).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let clean = sanitize_text(&line);
                    if !clean.is_empty() {
                        let _ = err_tx.send(clean);
                    }
                }
            })
        });

        state.state = TunnelState::Running;
        state.tunnel_pid = child_pid;
        if state.started_at.is_none() {
            state.started_at = Some(Utc::now());
        }
        state.session_ended_at = None;
        state.consecutive_failures = 0;
        state.control_channel_connected = current_agent_control_connected();
        state.updated_at = Utc::now();
        let _ = store.save_state(&state);

        info!(
            profile = %profile_name,
            pid = ?child_pid,
            mode = %active_profile.mode,
            ssh_host = %active_profile.ssh_host,
            ssh_port = active_profile.ssh_port,
            local_bind = %active_profile.local_bind,
            remote_bind = %active_profile.remote_bind,
            "Túnel iniciado y bajo supervisión"
        );

        let launched_at = Instant::now();
        let tcp_secs = active_profile
            .check_interval_secs
            .clamp(1, WATCHDOG_TCP_INTERVAL_SECS);
        let interval_dur = Duration::from_secs(tcp_secs);
        let http_interval = Duration::from_secs(active_profile.check_interval_secs.max(1));
        let mut watchdog_tick = tokio::time::interval(interval_dur);
        watchdog_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        watchdog_tick.tick().await;
        let warmup_sleep = tokio::time::sleep(Duration::from_secs(2));
        tokio::pin!(warmup_sleep);
        let mut did_warmup = false;
        let mut last_wall = SystemTime::now();
        let mut backoff_reset = false;
        let mut last_http_health_at: Option<Instant> = None;
        let mut stderr_ring: VecDeque<String> = VecDeque::new();

        let restart_reason: Option<String> = loop {
            tokio::select! {
                _ = &mut shutdown => {
                    info!(profile = %profile_name, "Deteniendo supervisor y proceso hijo");
                    terminate_child(&mut child).await;
                    mark_stopped(&store, &mut state);
                    return Ok(());
                }
                maybe_err = err_rx.recv() => {
                    if let Some(line) = maybe_err {
                        if stderr_ring.len() >= MAX_RECENT_ERRORS {
                            stderr_ring.pop_front();
                        }
                        stderr_ring.push_back(line.clone());
                        if is_actionable_stderr_line(&line) {
                            warn!(profile = %profile_name, worker_stderr = %line, "Error reportado por el worker SSH");
                        }
                    }
                }
                status = child.wait() => {
                    let msg = match status {
                        Ok(s) => format!("Proceso SSH terminó inesperadamente ({s})"),
                        Err(e) => format!("Error esperando proceso SSH: {e}"),
                    };
                    break Some(msg);
                }
                _ = &mut warmup_sleep, if !did_warmup => {
                    did_warmup = true;
                    run_probe_cycle(&active_profile, &mut state, true).await;
                    last_http_health_at = Some(Instant::now());
                    state.control_channel_connected = current_agent_control_connected();
                    state.updated_at = Utc::now();
                    let _ = store.save_state(&state);
                    if state.consecutive_failures >= active_profile.max_failures {
                        let msg = format!(
                            "Watchdog: {} fallos consecutivos en puerto {}",
                            state.consecutive_failures, active_profile.local_bind
                        );
                        terminate_child(&mut child).await;
                        break Some(msg);
                    }
                }
                _ = watchdog_tick.tick() => {
                    let now_wall = SystemTime::now();
                    if let Ok(elapsed) = now_wall.duration_since(last_wall)
                        && elapsed > interval_dur + Duration::from_secs(15)
                    {
                        info!(
                            profile = %profile_name,
                            wall_jump_secs = elapsed.as_secs(),
                            "Reanudación tras suspensión detectada; verificando túnel"
                        );
                    }
                    last_wall = now_wall;

                    if !backoff_reset
                        && launched_at.elapsed() >= Duration::from_secs(HEALTHY_RESET_SECS)
                        && state.consecutive_failures == 0
                    {
                        backoff.reset();
                        backoff_reset = true;
                    }

                    let run_http = last_http_health_at.is_none_or(|t| t.elapsed() >= http_interval);
                    run_probe_cycle(&active_profile, &mut state, run_http).await;
                    if run_http {
                        last_http_health_at = Some(Instant::now());
                    }
                    state.control_channel_connected = current_agent_control_connected();
                    state.updated_at = Utc::now();
                    let _ = store.save_state(&state);

                    if state.consecutive_failures >= active_profile.max_failures {
                        let msg = format!(
                            "Watchdog zombie: {} fallos consecutivos detectados en {}",
                            state.consecutive_failures, active_profile.local_bind
                        );
                        warn!(profile = %profile_name, "{msg}; reiniciando proceso hijo");
                        terminate_child(&mut child).await;
                        break Some(msg);
                    }
                }
            }
        };

        if let Some(handle) = stderr_task {
            let _ = tokio::time::timeout(Duration::from_millis(200), handle).await;
        }
        while let Ok(line) = err_rx.try_recv() {
            if stderr_ring.len() >= MAX_RECENT_ERRORS {
                stderr_ring.pop_front();
            }
            if is_actionable_stderr_line(&line) {
                warn!(profile = %profile_name, worker_stderr = %line, "Error reportado por el worker SSH");
            }
            stderr_ring.push_back(line);
        }

        if let Some(reason) = restart_reason {
            warn!(profile = %profile_name, reason = %reason, "Túnel caído; programando reconexión");
            let tail: Vec<String> = stderr_ring.into_iter().collect();
            state.push_error_with_stderr(reason, tail);
        }
        maybe_spawn_diag_snapshot(
            &diag_cfg,
            &abs_config,
            profile_name,
            attempt_reason,
            &mut last_diag_at,
        );

        state.state = TunnelState::Reconnecting;
        state.tunnel_pid = None;
        state.restart_count += 1;
        state.control_channel_connected = current_agent_control_connected();
        state.updated_at = Utc::now();
        let _ = store.save_state(&state);

        let delay = backoff.next_delay();
        info!(
            profile = %profile_name,
            delay_secs = delay.as_secs(),
            restarts = state.restart_count,
            "Esperando backoff antes de reconectar"
        );
        tokio::select! {
            _ = &mut shutdown => {
                mark_stopped(&store, &mut state);
                return Ok(());
            }
            _ = tokio::time::sleep(delay) => {}
        }
    }
}

async fn run_probe_cycle(
    profile: &ProfileConfig,
    state: &mut ProfileRuntimeState,
    run_http_health: bool,
) {
    let tcp_res = check_tcp_port(&profile.local_bind, Duration::from_secs(5)).await;
    let mut probe_failed = tcp_res.is_err();
    if let Err(err) = &tcp_res {
        warn!(profile = %state.profile, error = %err, "Sonda TCP del watchdog falló");
        state.push_error(err.clone());
    }

    if run_http_health && let Some(url) = &profile.health_url {
        let health = check_health(url, Duration::from_secs(5)).await;
        if profile.mode == TunnelMode::Local && !health.reachable {
            probe_failed = true;
            if let Some(err) = &health.error {
                state.push_error(format!("Health HTTP falló: {err}"));
            }
        }
        state.push_latency(health.latency_ms);
        state.last_health = Some(health);
    }

    if probe_failed {
        state.consecutive_failures += 1;
    } else {
        state.consecutive_failures = 0;
    }
}

/// Probe whether `<vps>:<remote_bind>` is currently listening via SSH `direct-tcpip`.
/// When `wait` is true, retries every 3 seconds until `timeout_secs` elapses.
pub async fn wait_for_remote_bind(
    profile_name: &str,
    profile: &ProfileConfig,
    wait: bool,
    timeout_secs: u64,
) -> Result<(String, u16)> {
    if profile.mode != TunnelMode::Local {
        bail!("'attach' aplica únicamente a perfiles en modo 'local' (-L)");
    }
    validate_profile_for_up(profile)?;

    let effective = resolve_effective_profile(profile_name, profile).await?;
    let (remote_host, remote_port) = parse_host_port(&effective.remote_bind)?;
    let identity_path = effective.expanded_identity_file()?;
    let known_hosts = effective.expanded_known_hosts()?;

    let deadline = Instant::now() + Duration::from_secs(timeout_secs.max(1));
    loop {
        let probe_res = match connect_russh_session(
            &effective.ssh_host,
            effective.ssh_port,
            &effective.ssh_user,
            identity_path.as_deref(),
            &known_hosts,
            false,
            None,
            effective.keepalive_jitter_secs,
            effective.proxy_command.as_deref(),
        )
        .await
        {
            Ok((handle, _rx)) => open_direct_tcpip_channel(&handle, &remote_host, remote_port)
                .await
                .map(|_| ()),
            Err(e) => Err(e),
        };

        match probe_res {
            Ok(()) => {
                return Ok((effective.ssh_host, effective.ssh_port));
            }
            Err(err) => {
                if !wait {
                    bail!(
                        "El endpoint remoto aún no está empujando el túnel en {}:{} ({}). Usa '--wait' para reintentar.",
                        remote_host,
                        remote_port,
                        sanitize_text(&err.to_string())
                    );
                }
                if Instant::now() >= deadline {
                    bail!(
                        "Timeout ({timeout_secs}s): el endpoint remoto no expuso {}:{} en {}:{}",
                        remote_host,
                        remote_port,
                        effective.ssh_host,
                        effective.ssh_port
                    );
                }
                info!(
                    profile = %profile_name,
                    remote_bind = %effective.remote_bind,
                    "Esperando a que el endpoint remoto empuje el túnel..."
                );
                tokio::time::sleep(Duration::from_secs(3)).await;
            }
        }
    }
}

/// Attach a local (`-L`) profile to a VPS only once `<vps>:<remote_bind>` is actually listening
/// (pushed by the remote reverse endpoint). With `wait = true`, retries until `timeout_secs`.
pub async fn run_attach(
    config_path: &Path,
    profile_name: &str,
    profile: &ProfileConfig,
    wait: bool,
    timeout_secs: u64,
) -> Result<()> {
    let (ssh_host, ssh_port) = wait_for_remote_bind(profile_name, profile, wait, timeout_secs).await?;
    let (remote_host, remote_port) = parse_host_port(&profile.remote_bind)?;
    println!(
        "Endpoint remoto listo en {}:{} a través de {}:{}; abriendo túnel local '{}'...",
        remote_host, remote_port, ssh_host, ssh_port, profile_name
    );
    run_supervisor(config_path, profile_name, profile).await
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CheckStatus {
    Pass,
    Warn,
    Fail,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DoctorCheck {
    pub name: String,
    pub status: CheckStatus,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DoctorReport {
    pub profile: String,
    pub ok: bool,
    pub checks: Vec<DoctorCheck>,
    #[serde(default)]
    pub suggested_actions: Vec<String>,
}

/// Derive concise remediation hints from `DoctorCheck` failures/warnings.
pub fn suggest_actions_from_checks(checks: &[DoctorCheck], profile: &ProfileConfig) -> Vec<String> {
    let mut actions = Vec::new();
    let mut push_unique = |msg: String| {
        if !actions.contains(&msg) {
            actions.push(msg);
        }
    };

    for chk in checks {
        if chk.status == CheckStatus::Pass {
            continue;
        }
        match chk.name.as_str() {
            "link" | "dhcp" => push_unique(
                "Interfaz sin enlace o sin concesión DHCP: verificar cable Ethernet, VLAN o autenticación 802.1X (requiere acceso físico / salvavidas)."
                    .to_string(),
            ),
            "dns_internal" => push_unique(format!(
                "DNS interno no resuelve '{}': verificar /etc/resolv.conf, VPN/VLAN o usar IP directa con `tetherctl remote set-local-bind` + `reload-config`.",
                profile.local_bind
            )),
            "reverse_target" | "target_tcp" => push_unique(format!(
                "Destino interno {} no alcanzable por TCP desde este equipo: verificar ruta, VLAN/firewall o si el servicio está caído.",
                profile.local_bind
            )),
            "ssh_tcp" | "vps_ssh_port" | "dns" => push_unique(format!(
                "Sin acceso al salto SSH {}:{}: revisar firewall del sitio (probar otro puerto en `tunnel_ports` como 8080/443) y `ufw`/Firewall Group del VPS.",
                profile.ssh_host, profile.ssh_port
            )),
            "known_hosts" => {
                if chk.detail.contains("ALERTA MITM") {
                    push_unique(format!(
                        "Host key cambiada en known_hosts: si recreaste el VPS intencionalmente, ejecuta `remote forget-host-key --host {}` o `ssh-keygen -R {}`.",
                        profile.ssh_host, profile.ssh_host
                    ));
                }
            }
            "identity_file" => push_unique(
                "Verificar existencia de la llave privada, ruta absoluta en servicios SYSTEM y permisos estrictos (chmod 600 en Linux / icacls en Windows)."
                    .to_string(),
            ),
            "agent_token_file" => push_unique(
                "Archivo agent.token ausente, vacío o con permisos laxos: aplicar `chmod 600` (Linux) o `icacls` restringido a SYSTEM/Administrators (Windows)."
                    .to_string(),
            ),
            "control_channel" => push_unique(
                "Canal de control caído: revisar token TETHER_AGENT_TOKEN en systemd/Task Scheduler, `permitlisten=\"127.0.0.1:<control_port>\"` y salida SSH al VPS."
                    .to_string(),
            ),
            "port_conflict" => push_unique(format!(
                "Bind {} ocupado por otro proceso: liberar puerto o cambiar `local_bind`.",
                profile.local_bind
            )),
            _ => {}
        }
    }
    actions
}

/// Run preflight diagnostics (`doctor`) checking config, key/permissions, local known_hosts,
/// and (unless `skip_network` is true) DNS, TCP ports, SSH banner, `known_hosts`, `reverse_target`,
/// `health_url`, and cloud state without making mutating calls.
pub async fn run_doctor(
    config_path: &Path,
    cfg: &Config,
    profile_name: &str,
    skip_network: bool,
) -> DoctorReport {
    let mut checks = Vec::new();
    let mut has_fail = false;

    let Some(profile) = cfg.profiles.get(profile_name) else {
        checks.push(DoctorCheck {
            name: "config".to_string(),
            status: CheckStatus::Fail,
            detail: format!(
                "Perfil '{profile_name}' no encontrado en {}",
                config_path.display()
            ),
        });
        return DoctorReport {
            profile: profile_name.to_string(),
            ok: false,
            checks,
            suggested_actions: vec![format!(
                "Definir [profiles.{profile_name}] en {} o usar `tetherctl init`.",
                config_path.display()
            )],
        };
    };

    match profile.validate(profile_name) {
        Ok(()) => checks.push(DoctorCheck {
            name: "config".to_string(),
            status: CheckStatus::Pass,
            detail: format!("Configuración válida en {}", config_path.display()),
        }),
        Err(e) => {
            has_fail = true;
            checks.push(DoctorCheck {
                name: "config".to_string(),
                status: CheckStatus::Fail,
                detail: sanitize_text(&e.to_string()),
            });
        }
    }

    match profile.expanded_identity_file() {
        Ok(Some(id_path)) => {
            if id_path.exists() {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let mode = fs::metadata(&id_path)
                        .map(|m| m.permissions().mode() & 0o777)
                        .unwrap_or(0o600);
                    if mode & 0o077 != 0 {
                        checks.push(DoctorCheck {
                            name: "identity_file".to_string(),
                            status: CheckStatus::Warn,
                            detail: format!(
                                "{} existe pero tiene permisos {:03o} (recomendado 0600)",
                                id_path.display(),
                                mode
                            ),
                        });
                    } else {
                        checks.push(DoctorCheck {
                            name: "identity_file".to_string(),
                            status: CheckStatus::Pass,
                            detail: format!("{} presente (permisos {:03o})", id_path.display(), mode),
                        });
                    }
                }
                #[cfg(not(unix))]
                checks.push(DoctorCheck {
                    name: "identity_file".to_string(),
                    status: CheckStatus::Pass,
                    detail: format!("{} presente", id_path.display()),
                });
            } else {
                has_fail = true;
                checks.push(DoctorCheck {
                    name: "identity_file".to_string(),
                    status: CheckStatus::Fail,
                    detail: format!("Llave privada no encontrada: {}", id_path.display()),
                });
            }
        }
        Ok(None) => {
            let sock = std::env::var("SSH_AUTH_SOCK").ok();
            let status = if sock.as_deref().is_some_and(|s| !s.is_empty()) || cfg!(windows) {
                CheckStatus::Pass
            } else {
                CheckStatus::Warn
            };
            checks.push(DoctorCheck {
                name: "identity_file".to_string(),
                status,
                detail: "identity_file omitido; autenticará mediante ssh-agent".to_string(),
            });
        }
        Err(e) => {
            has_fail = true;
            checks.push(DoctorCheck {
                name: "identity_file".to_string(),
                status: CheckStatus::Fail,
                detail: sanitize_text(&e.to_string()),
            });
        }
    }

    let token_env = cfg
        .agent
        .as_ref()
        .map(|a| a.token_env.as_str())
        .unwrap_or("TETHER_AGENT_TOKEN");
    let env_token_file = std::env::var(format!("{token_env}_FILE"))
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            std::env::var(crate::rpc::AGENT_TOKEN_FILE_ENV)
                .ok()
                .filter(|s| !s.trim().is_empty())
        });
    let sibling_token = config_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
        .join("agent.token");
    let token_file_candidate = if let Some(raw_path) = env_token_file {
        Some(crate::config::expand_tilde(&raw_path).map_err(|e| sanitize_text(&e.to_string())))
    } else if sibling_token.exists() {
        Some(Ok(sibling_token))
    } else {
        None
    };

    if let Some(tok_res) = token_file_candidate {
        match tok_res {
            Ok(tok_path) => match crate::rpc::check_token_file_security(&tok_path) {
                Ok(()) => checks.push(DoctorCheck {
                    name: "agent_token_file".to_string(),
                    status: CheckStatus::Pass,
                    detail: format!(
                        "Archivo de token {} válido (permisos estrictos)",
                        tok_path.display()
                    ),
                }),
                Err(msg) => {
                    has_fail = true;
                    checks.push(DoctorCheck {
                        name: "agent_token_file".to_string(),
                        status: CheckStatus::Fail,
                        detail: sanitize_text(&msg),
                    });
                }
            },
            Err(err) => {
                has_fail = true;
                checks.push(DoctorCheck {
                    name: "agent_token_file".to_string(),
                    status: CheckStatus::Fail,
                    detail: err,
                });
            }
        }
    }

    let cloud_state = CloudStateStore::default_store().load_state(profile_name);
    let target_host = if profile.ssh_host.trim().eq_ignore_ascii_case("auto") {
        cloud_state
            .as_ref()
            .map(|c| c.ip.clone())
            .unwrap_or_default()
    } else {
        profile.ssh_host.clone()
    };

    if skip_network {
        if let Ok(kh_path) = profile.expanded_known_hosts() {
            let status = if kh_path.exists() {
                CheckStatus::Pass
            } else {
                CheckStatus::Warn
            };
            checks.push(DoctorCheck {
                name: "known_hosts".to_string(),
                status,
                detail: if kh_path.exists() {
                    format!("Archivo known_hosts presente en {}", kh_path.display())
                } else {
                    format!(
                        "{} aún no existe (se creará con accept-new o ssh-keyscan)",
                        kh_path.display()
                    )
                },
            });
        }
        checks.push(DoctorCheck {
            name: "network_mode".to_string(),
            status: CheckStatus::Pass,
            detail: "Modo --skip-network activo (validación offline previa a entrega)".to_string(),
        });
        let actions = suggest_actions_from_checks(&checks, profile);
        return DoctorReport {
            profile: profile_name.to_string(),
            ok: !has_fail,
            checks,
            suggested_actions: actions,
        };
    }

    if target_host.is_empty() {
        checks.push(DoctorCheck {
            name: "cloud_state".to_string(),
            status: CheckStatus::Warn,
            detail: "ssh_host = 'auto' sin instancia cloud activa registrada".to_string(),
        });
    } else {
        if let Some(cs) = &cloud_state {
            let now = Utc::now();
            let cost = cs.estimated_cost_usd(now);
            let status = if cs.is_cost_exceeded(now) || (!cs.is_persistent() && cs.is_ttl_expired(now))
            {
                CheckStatus::Warn
            } else {
                CheckStatus::Pass
            };
            checks.push(DoctorCheck {
                name: "cloud_state".to_string(),
                status,
                detail: format!(
                    "Instancia {} ({}) | costo ${:.4} USD | TTL: {}",
                    cs.instance_id,
                    cs.ip,
                    cost,
                    cs.format_ttl_remaining(now)
                ),
            });
        }

        let ports = profile.effective_tunnel_ports();
        let primary_port = ports.first().copied().unwrap_or(profile.ssh_port);

        match tokio::net::lookup_host((target_host.as_str(), primary_port))
            .await
            .map(|mut addrs| addrs.next().is_some())
        {
            Ok(true) => checks.push(DoctorCheck {
                name: "dns".to_string(),
                status: CheckStatus::Pass,
                detail: format!("Host '{target_host}' resuelto correctamente"),
            }),
            Ok(false) | Err(_) => {
                has_fail = true;
                checks.push(DoctorCheck {
                    name: "dns".to_string(),
                    status: CheckStatus::Fail,
                    detail: format!("No se pudo resolver DNS para '{target_host}'"),
                });
            }
        }

        let (reachable_port, any_open) =
            select_reachable_tunnel_port(&target_host, &ports, Duration::from_secs(3)).await;
        if any_open {
            checks.push(DoctorCheck {
                name: "ssh_tcp".to_string(),
                status: CheckStatus::Pass,
                detail: format!("{target_host}:{reachable_port} accesible (de {:?})", ports),
            });

            match probe_ssh_banner(&target_host, reachable_port, Duration::from_secs(3)).await {
                Ok(banner) => checks.push(DoctorCheck {
                    name: "ssh_banner".to_string(),
                    status: CheckStatus::Pass,
                    detail: banner,
                }),
                Err(e) => {
                    has_fail = true;
                    checks.push(DoctorCheck {
                        name: "ssh_banner".to_string(),
                        status: CheckStatus::Fail,
                        detail: sanitize_text(&e.to_string()),
                    });
                }
            }

            let kh_path = profile
                .expanded_known_hosts()
                .unwrap_or_else(|_| PathBuf::from("~/.ssh/known_hosts"));
            match probe_host_key_status(&target_host, reachable_port, &kh_path, Duration::from_secs(5))
                .await
            {
                HostKeyCheckStatus::Known => checks.push(DoctorCheck {
                    name: "known_hosts".to_string(),
                    status: CheckStatus::Pass,
                    detail: format!("Host key coincide con {}", kh_path.display()),
                }),
                HostKeyCheckStatus::New => checks.push(DoctorCheck {
                    name: "known_hosts".to_string(),
                    status: CheckStatus::Warn,
                    detail: format!(
                        "Host nuevo; StrictHostKeyChecking=accept-new lo registrará en {}",
                        kh_path.display()
                    ),
                }),
                HostKeyCheckStatus::KeyChanged { line } => {
                    has_fail = true;
                    checks.push(DoctorCheck {
                        name: "known_hosts".to_string(),
                        status: CheckStatus::Fail,
                        detail: format!(
                            "ALERTA MITM: la llave del host cambió respecto a {} línea {line}",
                            kh_path.display()
                        ),
                    });
                }
                HostKeyCheckStatus::Unreachable(msg) => {
                    has_fail = true;
                    checks.push(DoctorCheck {
                        name: "known_hosts".to_string(),
                        status: CheckStatus::Fail,
                        detail: msg,
                    });
                }
            }
        } else {
            has_fail = true;
            checks.push(DoctorCheck {
                name: "ssh_tcp".to_string(),
                status: CheckStatus::Fail,
                detail: format!("Ningún puerto en {:?} está abierto en {target_host}", ports),
            });
        }
    }

    if profile.mode == TunnelMode::Reverse {
        if let Ok((local_host, local_port)) = parse_host_port(&profile.local_bind)
            && local_host.parse::<std::net::IpAddr>().is_err()
        {
            match tokio::net::lookup_host((local_host.as_str(), local_port)).await {
                Ok(addrs) => {
                    let resolved: Vec<String> = addrs.map(|a| a.ip().to_string()).collect();
                    if resolved.is_empty() {
                        has_fail = true;
                        checks.push(DoctorCheck {
                            name: "dns_internal".to_string(),
                            status: CheckStatus::Fail,
                            detail: format!("Hostname interno '{local_host}' sin registros A/AAAA"),
                        });
                    } else {
                        checks.push(DoctorCheck {
                            name: "dns_internal".to_string(),
                            status: CheckStatus::Pass,
                            detail: format!(
                                "Hostname interno '{local_host}' resuelve a {}",
                                resolved.join(", ")
                            ),
                        });
                    }
                }
                Err(e) => {
                    has_fail = true;
                    checks.push(DoctorCheck {
                        name: "dns_internal".to_string(),
                        status: CheckStatus::Fail,
                        detail: format!(
                            "Error resolviendo hostname interno '{local_host}': {}",
                            sanitize_text(&e.to_string())
                        ),
                    });
                }
            }
        }

        match check_tcp_port(&profile.local_bind, Duration::from_secs(3)).await {
            Ok(()) => checks.push(DoctorCheck {
                name: "reverse_target".to_string(),
                status: CheckStatus::Pass,
                detail: format!(
                    "Destino interno {} alcanzable por TCP desde este equipo",
                    profile.local_bind
                ),
            }),
            Err(err) => checks.push(DoctorCheck {
                name: "reverse_target".to_string(),
                status: CheckStatus::Warn,
                detail: format!(
                    "Destino interno {} no responde en TCP desde este equipo: {err}",
                    profile.local_bind
                ),
            }),
        }
    }

    let health_url = profile.effective_health_url();
    let health = check_health(&health_url, Duration::from_secs(3)).await;
    if health.reachable {
        checks.push(DoctorCheck {
            name: "health_url".to_string(),
            status: CheckStatus::Pass,
            detail: format!(
                "{} -> HTTP {} ({} ms)",
                health.url,
                health.http_status.unwrap_or(0),
                health.latency_ms
            ),
        });
    } else {
        checks.push(DoctorCheck {
            name: "health_url".to_string(),
            status: CheckStatus::Warn,
            detail: format!(
                "{} no responde aún (normal si el túnel no está levantado): {}",
                health.url,
                health.error.unwrap_or_else(|| "sin respuesta".to_string())
            ),
        });
    }

    let suggested_actions = suggest_actions_from_checks(&checks, profile);
    DoctorReport {
        profile: profile_name.to_string(),
        ok: !has_fail,
        checks,
        suggested_actions,
    }
}

fn spawn_tunnel_child(
    abs_config: &Path,
    profile_name: &str,
    profile: &ProfileConfig,
) -> Result<Child> {
    let mut cmd = match profile.backend {
        SshBackend::Russh => {
            let exe = std::env::current_exe()
                .context("No se pudo resolver la ruta del binario actual")?;
            let mut c = Command::new(exe);
            c.arg("--config")
                .arg(abs_config)
                .arg("_worker")
                .arg("--profile")
                .arg(profile_name);
            c
        }
        SshBackend::Openssh => {
            let args = ssh::build_openssh_args(profile)?;
            let mut c = Command::new("ssh");
            c.args(args);
            c
        }
    };

    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let child = cmd
        .spawn()
        .with_context(|| format!("Fallo al ejecutar backend SSH ({})", profile.backend))?;
    Ok(child)
}

async fn terminate_child(child: &mut Child) {
    let _ = child.start_kill();
    let _ = tokio::time::timeout(Duration::from_secs(5), child.wait()).await;
}

fn mark_stopped(store: &StateStore, state: &mut ProfileRuntimeState) {
    state.state = TunnelState::Stopped;
    state.tunnel_pid = None;
    state.session_ended_at = Some(Utc::now());
    state.updated_at = Utc::now();
    let _ = store.save_state(state);
}

fn maybe_spawn_diag_snapshot(
    diag_cfg: &crate::config::DiagConfig,
    abs_config: &Path,
    profile_name: &str,
    reason: &str,
    last_diag_at: &mut Option<Instant>,
) {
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

    let cfg_path = abs_config.to_path_buf();
    let profile = profile_name.to_string();
    let reason_owned = reason.to_string();
    tokio::spawn(async move {
        if let Ok(cfg) = Config::load(&cfg_path)
            && let Err(e) =
                crate::diag::collect_diag_snapshot(&cfg_path, &cfg, &profile, &reason_owned, None)
                    .await
        {
            warn!(
                profile = %profile,
                error = %sanitize_text(&e.to_string()),
                "No se pudo guardar snapshot diagnóstico"
            );
        }
    });
}

async fn supervisor_shutdown_signal() {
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

/// Helper to load state for a single profile or build an idle `Stopped` snapshot from config.
pub fn load_or_default_state(
    store: &StateStore,
    profile_name: &str,
    profile: &ProfileConfig,
) -> ProfileRuntimeState {
    let agent_state = crate::agent::AgentStateStore::default_store().load_state();
    if let Some(mut existing) = store.load_state(profile_name) {
        existing.control_channel_connected =
            effective_control_channel_connected(&existing, agent_state.as_ref());
        return existing;
    }
    ProfileRuntimeState {
        profile: profile_name.to_string(),
        mode: profile.mode,
        local_bind: profile.local_bind.clone(),
        remote_bind: profile.remote_bind.clone(),
        ssh_host: profile.ssh_host.clone(),
        ssh_port: profile.ssh_port,
        active_tunnel_port: None,
        control_channel_connected: agent_state.is_some_and(|a| a.connected),
        remote_endpoint_name: profile.remote_agent.clone(),
        state: TunnelState::Stopped,
        supervisor_pid: None,
        tunnel_pid: None,
        started_at: None,
        session_ended_at: None,
        updated_at: Utc::now(),
        restart_count: 0,
        consecutive_failures: 0,
        last_health: None,
        latency_history: Vec::new(),
        recent_errors: Vec::new(),
    }
}

/// Remove local state/log files for a single profile or the entire state/logs directory (`--all`).
/// Never modifies or destroys cloud instances.
pub fn clean_local_state(profile: Option<&str>, all: bool) -> Result<Vec<PathBuf>> {
    let base = resolve_base_data_dir();
    clean_local_state_in_dir(&base, profile, all)
}

pub fn clean_local_state_in_dir(
    base_dir: &Path,
    profile: Option<&str>,
    all: bool,
) -> Result<Vec<PathBuf>> {
    let mut removed = Vec::new();
    let custom_data_dir = std::env::var("TETHER_DATA_DIR")
        .ok()
        .is_some_and(|v| !v.trim().is_empty());
    let custom_override = !custom_data_dir
        && std::env::var("TETHER_STATE_DIR")
            .ok()
            .is_some_and(|v| !v.trim().is_empty())
        && base_dir == resolve_base_data_dir();
    let state_dir = if custom_override {
        base_dir.to_path_buf()
    } else {
        base_dir.join("state")
    };
    let logs_dir = if base_dir == resolve_base_data_dir()
        && let Ok(log_override) = std::env::var("TETHER_LOG_DIR")
        && !log_override.trim().is_empty()
    {
        PathBuf::from(log_override)
    } else {
        base_dir.join("logs")
    };

    if all {
        for dir in [&state_dir, &logs_dir] {
            if let Ok(entries) = fs::read_dir(dir) {
                for entry in entries.flatten() {
                    let p = entry.path();
                    if p.is_file() && fs::remove_file(&p).is_ok() {
                        removed.push(p);
                    }
                }
            }
        }
        return Ok(removed);
    }

    let Some(prof) = profile.map(str::trim).filter(|s| !s.is_empty()) else {
        bail!("Debes indicar --profile <nombre> o --all para limpiar.");
    };
    let safe_name: String = prof
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();

    for file_name in [format!("{safe_name}.json"), format!("cloud-{safe_name}.json")] {
        let candidate = state_dir.join(file_name);
        if candidate.exists() && fs::remove_file(&candidate).is_ok() {
            removed.push(candidate);
        }
    }

    // Remove rotated historical log files (`tetherctl.log.*`).
    if let Ok(entries) = fs::read_dir(&logs_dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if let Some(fname) = p.file_name().and_then(|s| s.to_str())
                && fname.starts_with("tetherctl.log.")
                && fs::remove_file(&p).is_ok()
            {
                removed.push(p);
            }
        }
    }

    Ok(removed)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LogRotateReport {
    pub rotated: bool,
    pub log_path: String,
    pub previous_bytes: u64,
    pub backup_path: Option<String>,
}

/// Immediately rotate `path` (`log -> log.1 -> log.2 -> log.3`) and create a fresh `0600` file.
pub fn rotate_log_file_now(path: &Path) -> Result<LogRotateReport> {
    if !path.exists() {
        return Ok(LogRotateReport {
            rotated: false,
            log_path: path.display().to_string(),
            previous_bytes: 0,
            backup_path: None,
        });
    }
    let previous_bytes = fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    for idx in (1..=MAX_LOG_ROTATIONS).rev() {
        let src = if idx == 1 {
            path.to_path_buf()
        } else {
            PathBuf::from(format!("{}.{}", path.display(), idx - 1))
        };
        let dst = PathBuf::from(format!("{}.{}", path.display(), idx));
        if src.exists() {
            fs::rename(&src, &dst).with_context(|| {
                format!("No se pudo rotar {} -> {}", src.display(), dst.display())
            })?;
        }
    }
    crate::diag::atomic_write_0600(path, b"")?;
    Ok(LogRotateReport {
        rotated: true,
        log_path: path.display().to_string(),
        previous_bytes,
        backup_path: Some(format!("{}.1", path.display())),
    })
}

/// Immediately rotate the active `logs/tetherctl.log` file.
pub fn rotate_default_log_now() -> Result<LogRotateReport> {
    rotate_log_file_now(&log_file_path())
}

/// Remove entries matching `host` (or `[host]:port`) from `kh_path`, optionally writing `.bak`.
pub fn strip_host_from_known_hosts(
    kh_path: &Path,
    host: &str,
    write_backup: bool,
) -> Result<usize> {
    if !kh_path.exists() {
        return Ok(0);
    }
    let raw = fs::read_to_string(kh_path)
        .with_context(|| format!("No se pudo leer {}", kh_path.display()))?;
    let bracket_prefix = format!("[{host}]:");
    let mut kept = Vec::new();
    let mut removed = 0usize;
    for line in raw.lines() {
        let first_field = line.split_whitespace().next().unwrap_or("");
        let matches = first_field
            .split(',')
            .any(|tok| tok.eq_ignore_ascii_case(host) || tok.starts_with(&bracket_prefix));
        if matches {
            removed += 1;
        } else {
            kept.push(line);
        }
    }
    if removed == 0 {
        return Ok(0);
    }
    if write_backup {
        let bak_path = PathBuf::from(format!("{}.bak", kh_path.display()));
        crate::diag::atomic_write_0600(&bak_path, raw.as_bytes())?;
    }
    let next_body = if kept.is_empty() {
        String::new()
    } else {
        format!("{}\n", kept.join("\n"))
    };
    crate::diag::atomic_write_0600(kh_path, next_body.as_bytes())?;
    Ok(removed)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RepairFinding {
    pub kind: String,
    pub severity: String,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RepairReport {
    pub profile: String,
    pub dry_run: bool,
    pub healthy_after: bool,
    pub findings: Vec<RepairFinding>,
    pub actions_taken: Vec<String>,
    pub suggested_next_steps: Vec<String>,
}

/// Diagnose and optionally repair local connection state for `profile_name` inside `base_dir`:
/// - stale lockfiles (`state/<p>.lock` whose PID is dead)
/// - corrupt runtime JSON (`state/<p>.json` -> backed up to `.json.bak`)
/// - state drift against live PIDs and `state/agent.json`
/// - optional `known_hosts` reset (with `.bak`)
pub fn repair_profile_in_dir(
    base_dir: &Path,
    profile_name: &str,
    profile: &ProfileConfig,
    reset_known_hosts: bool,
    apply: bool,
) -> Result<RepairReport> {
    let state_dir = base_dir.join("state");
    let store = StateStore::with_dir(state_dir.clone());
    let lock_path = store.lock_path(profile_name);
    let state_path = store.state_path(profile_name);

    let mut findings = Vec::new();
    let mut actions_taken = Vec::new();
    let mut suggested_next_steps = Vec::new();

    // 1. Stale PID lockfile detection.
    if lock_path.exists() {
        let raw_pid = fs::read_to_string(&lock_path).unwrap_or_default();
        let pid_opt = raw_pid.trim().parse::<u32>().ok();
        match pid_opt {
            Some(pid) if is_pid_alive(pid) => {
                findings.push(RepairFinding {
                    kind: "live_lockfile".to_string(),
                    severity: "info".to_string(),
                    detail: format!(
                        "Lockfile activo {} pertenece a PID vivo {pid}; no se toca.",
                        lock_path.display()
                    ),
                });
            }
            _ => {
                findings.push(RepairFinding {
                    kind: "stale_lockfile".to_string(),
                    severity: "warn".to_string(),
                    detail: format!(
                        "Lockfile huérfano detectado en {} (PID muerto o inválido).",
                        lock_path.display()
                    ),
                });
                if apply {
                    fs::remove_file(&lock_path).with_context(|| {
                        format!("No se pudo eliminar lockfile {}", lock_path.display())
                    })?;
                    actions_taken.push(format!(
                        "Eliminado lockfile huérfano {}",
                        lock_path.display()
                    ));
                }
            }
        }
    }

    // 2. Corrupt JSON detection & atomic backup, plus state-vs-agent drift checks.
    let agent_state = crate::agent::AgentStateStore::new(state_dir).load_state();
    if state_path.exists() {
        match fs::read_to_string(&state_path)
            .ok()
            .and_then(|s| serde_json::from_str::<ProfileRuntimeState>(&s).ok())
        {
            None => {
                let bak_path = PathBuf::from(format!("{}.bak", state_path.display()));
                findings.push(RepairFinding {
                    kind: "corrupt_profile_state".to_string(),
                    severity: "error".to_string(),
                    detail: format!(
                        "Archivo de estado corrupto o ilegible: {}",
                        state_path.display()
                    ),
                });
                if apply {
                    fs::rename(&state_path, &bak_path).with_context(|| {
                        format!(
                            "No se pudo respaldar {} -> {}",
                            state_path.display(),
                            bak_path.display()
                        )
                    })?;
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::PermissionsExt;
                        let _ = fs::set_permissions(&bak_path, fs::Permissions::from_mode(0o600));
                    }
                    actions_taken.push(format!(
                        "Respaldado estado corrupto a {} para reinicialización limpia",
                        bak_path.display()
                    ));
                }
            }
            Some(mut st) => {
                let mut needs_save = false;
                let any_alive = st.supervisor_pid.is_some_and(is_pid_alive)
                    || st.tunnel_pid.is_some_and(is_pid_alive);
                if st.state != TunnelState::Stopped && !any_alive {
                    findings.push(RepairFinding {
                        kind: "dead_pid_state_drift".to_string(),
                        severity: "warn".to_string(),
                        detail: format!(
                            "Estado marcaba '{}' pero sus PIDs ({:?}/{:?}) ya no viven.",
                            st.state, st.supervisor_pid, st.tunnel_pid
                        ),
                    });
                    if apply {
                        st.state = TunnelState::Stopped;
                        st.supervisor_pid = None;
                        st.tunnel_pid = None;
                        st.updated_at = Utc::now();
                        needs_save = true;
                        actions_taken.push(format!(
                            "Normalizado estado de '{profile_name}' a 'stopped' sin PIDs huérfanos"
                        ));
                    }
                }
                if let Some(ref ag) = agent_state
                    && st.control_channel_connected != ag.connected
                {
                    findings.push(RepairFinding {
                        kind: "agent_channel_drift".to_string(),
                        severity: "warn".to_string(),
                        detail: format!(
                            "Inconsistencia: perfil reportaba control_channel_connected={} pero agent.json tiene {}.",
                            st.control_channel_connected, ag.connected
                        ),
                    });
                    if apply {
                        st.control_channel_connected = ag.connected;
                        st.updated_at = Utc::now();
                        needs_save = true;
                        actions_taken.push(format!(
                            "Sincronizado control_channel_connected={} con state/agent.json",
                            ag.connected
                        ));
                    }
                }
                if st.restart_count >= 5 {
                    findings.push(RepairFinding {
                        kind: "high_restart_count".to_string(),
                        severity: "warn".to_string(),
                        detail: format!(
                            "Reintentos acumulados altos (restart_count={}); revisa conectividad o VPS.",
                            st.restart_count
                        ),
                    });
                    suggested_next_steps.push(format!(
                        "Ejecuta `tetherctl doctor --profile {profile_name}` y revisa logs recientes."
                    ));
                }
                if apply && needs_save {
                    store.save_state(&st)?;
                }
            }
        }
    }

    // 3. Optional known_hosts reset for this profile's SSH host.
    if reset_known_hosts {
        let kh_path = profile.expanded_known_hosts()?;
        if kh_path.exists() {
            findings.push(RepairFinding {
                kind: "known_hosts_reset".to_string(),
                severity: "info".to_string(),
                detail: format!(
                    "Se limpiarán entradas de '{}' en {} (con respaldo .bak).",
                    profile.ssh_host,
                    kh_path.display()
                ),
            });
            if apply {
                let removed = strip_host_from_known_hosts(&kh_path, &profile.ssh_host, true)?;
                actions_taken.push(format!(
                    "Eliminadas {removed} entrada(s) de '{}' en {} (backup .bak creado)",
                    profile.ssh_host,
                    kh_path.display()
                ));
            }
        }
    }

    if !actions_taken.is_empty() {
        suggested_next_steps.push(
            "Reinicia el servicio (ej. `sudo systemctl restart <servicio>.service` o `Restart-ScheduledTask`)."
                .to_string(),
        );
    }

    let unresolved_problems = findings
        .iter()
        .any(|f| f.severity == "error" || (f.severity == "warn" && f.kind != "high_restart_count"));
    let healthy_after = apply || !unresolved_problems;

    Ok(RepairReport {
        profile: profile_name.to_string(),
        dry_run: !apply,
        healthy_after,
        findings,
        actions_taken,
        suggested_next_steps,
    })
}

/// Diagnose and repair local connection state in the configured base data directory.
pub fn repair_profile(
    profile_name: &str,
    profile: &ProfileConfig,
    reset_known_hosts: bool,
    apply: bool,
) -> Result<RepairReport> {
    repair_profile_in_dir(
        &resolve_base_data_dir(),
        profile_name,
        profile,
        reset_known_hosts,
        apply,
    )
}

/// Validate SSH key existence (when `identity_file` is explicitly configured) before launching supervisor.
pub fn validate_profile_for_up(profile: &ProfileConfig) -> Result<()> {
    if let Some(identity) = profile.expanded_identity_file()?
        && !identity.exists()
    {
        bail!(
            "No existe la llave privada SSH configurada: {}",
            identity.display()
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use tokio::net::TcpListener;

    #[test]
    fn backoff_follows_exact_sequence_with_jitter_and_resets() {
        let mut backoff = BackoffSchedule::new();
        let bases: Vec<u64> = (0..7).map(|_| backoff.next_base_delay_secs()).collect();
        assert_eq!(bases, vec![3, 5, 10, 20, 30, 30, 30]);

        backoff.reset();
        assert_eq!(backoff.next_base_delay_secs(), 3);

        for base in [3u64, 5, 10, 20, 30] {
            for sample in [0u64, 1, 17, 999_999] {
                let d = apply_backoff_jitter(base, sample);
                let ms = d.as_millis() as u64;
                assert!(ms >= base * 800 && ms <= base * 1200);
            }
        }
    }

    #[test]
    fn clean_local_state_removes_profile_and_all_safely() {
        let tmp = std::env::temp_dir().join(format!("tetherctl-clean-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let state_dir = tmp.join("state");
        let logs_dir = tmp.join("logs");
        fs::create_dir_all(&state_dir).unwrap();
        fs::create_dir_all(&logs_dir).unwrap();

        fs::write(state_dir.join("p1.json"), "{}").unwrap();
        fs::write(state_dir.join("cloud-p1.json"), "{}").unwrap();
        fs::write(state_dir.join("p2.json"), "{}").unwrap();
        fs::write(logs_dir.join("tetherctl.log"), "active").unwrap();
        fs::write(logs_dir.join("tetherctl.log.1"), "old").unwrap();

        let removed_p1 = clean_local_state_in_dir(&tmp, Some("p1"), false).unwrap();
        assert_eq!(removed_p1.len(), 3);
        assert!(!state_dir.join("p1.json").exists());
        assert!(!state_dir.join("cloud-p1.json").exists());
        assert!(state_dir.join("p2.json").exists());
        assert!(logs_dir.join("tetherctl.log").exists());
        assert!(!logs_dir.join("tetherctl.log.1").exists());

        let removed_all = clean_local_state_in_dir(&tmp, None, true).unwrap();
        assert_eq!(removed_all.len(), 2);
        assert!(!state_dir.join("p2.json").exists());
        assert!(!logs_dir.join("tetherctl.log").exists());
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn state_store_persists_and_loads_atomically() {
        let tmp_dir = std::env::temp_dir().join(format!(
            "tetherctl-test-state-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&tmp_dir);
        let store = StateStore::with_dir(tmp_dir.clone());

        let state = ProfileRuntimeState {
            profile: "lab-http".to_string(),
            mode: TunnelMode::Local,
            local_bind: "127.0.0.1:8080".to_string(),
            remote_bind: "127.0.0.1:9000".to_string(),
            ssh_host: "203.0.113.10".to_string(),
            ssh_port: 22,
            active_tunnel_port: Some(8080),
            control_channel_connected: true,
            remote_endpoint_name: Some("endpoint-c".to_string()),
            state: TunnelState::Running,
            supervisor_pid: Some(std::process::id()),
            tunnel_pid: Some(12345),
            started_at: Some(Utc::now()),
            session_ended_at: None,
            updated_at: Utc::now(),
            restart_count: 1,
            consecutive_failures: 0,
            last_health: None,
            latency_history: vec![12, 15, 11],
            recent_errors: vec![],
        };

        store.save_state(&state).unwrap();
        let loaded = store.load_state("lab-http").unwrap();
        assert_eq!(loaded.profile, "lab-http");
        assert_eq!(loaded.state, TunnelState::Running);
        assert_eq!(loaded.active_tunnel_port, Some(8080));
        assert_eq!(loaded.latency_history, vec![12, 15, 11]);

        let _ = fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn dead_pid_downgrades_state_to_stopped() {
        let state = ProfileRuntimeState {
            profile: "stale".to_string(),
            mode: TunnelMode::Local,
            local_bind: "127.0.0.1:8080".to_string(),
            remote_bind: "127.0.0.1:9000".to_string(),
            ssh_host: "203.0.113.10".to_string(),
            ssh_port: 22,
            active_tunnel_port: None,
            control_channel_connected: false,
            remote_endpoint_name: None,
            state: TunnelState::Running,
            supervisor_pid: Some(u32::MAX - 1),
            tunnel_pid: Some(u32::MAX - 2),
            started_at: Some(Utc::now()),
            session_ended_at: None,
            updated_at: Utc::now(),
            restart_count: 0,
            consecutive_failures: 0,
            last_health: None,
            latency_history: vec![],
            recent_errors: vec![],
        };
        let eff = effective_state(state);
        assert_eq!(eff.state, TunnelState::Stopped);
        assert!(eff.tunnel_pid.is_none());
    }

    #[test]
    fn rotating_log_writer_rotates_past_limit() {
        let tmp_dir = std::env::temp_dir().join(format!(
            "tetherctl-test-log-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&tmp_dir);
        fs::create_dir_all(&tmp_dir).unwrap();
        let log_path = tmp_dir.join("tetherctl.log");

        let writer = RotatingLogWriter::new(log_path.clone(), 64, 2);
        let mut handle = writer.make_writer();
        for i in 0..10 {
            writeln!(handle, "evento-prueba-numero-{i:02}-abcdefghij").unwrap();
        }
        assert!(log_path.exists());
        assert!(PathBuf::from(format!("{}.1", log_path.display())).exists());

        let _ = fs::remove_dir_all(&tmp_dir);
    }

    #[tokio::test]
    async fn doctor_detects_missing_identity_and_closed_port() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let closed_port = listener.local_addr().unwrap().port();
        drop(listener);

        let mut cfg = Config::default();
        cfg.profiles.insert(
            "broken".to_string(),
            ProfileConfig {
                mode: TunnelMode::Local,
                ssh_host: "127.0.0.1".to_string(),
                ssh_port: closed_port,
                tunnel_port: None,
                tunnel_ports: vec![],
                ssh_user: "audit".to_string(),
                identity_file: Some("/nonexistent/path/id_ed25519_does_not_exist".to_string()),
                local_bind: "127.0.0.1:18080".to_string(),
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

        let rep = run_doctor(Path::new("tether.toml"), &cfg, "broken", false).await;
        assert!(!rep.ok);
        assert!(rep
            .checks
            .iter()
            .any(|c| c.name == "identity_file" && c.status == CheckStatus::Fail));
        assert!(rep
            .checks
            .iter()
            .any(|c| c.name == "ssh_tcp" && c.status == CheckStatus::Fail));
    }

    #[test]
    fn known_hosts_check_detects_changed_host_key() {
        let tmp = std::env::temp_dir().join(format!("tetherctl-kh-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        let kh_path = tmp.join("known_hosts");

        let seed1 = [1u8; 32];
        let seed2 = [2u8; 32];
        let k1 = russh::keys::PrivateKey::from(russh::keys::ssh_key::private::Ed25519Keypair::from_seed(&seed1));
        let k2 = russh::keys::PrivateKey::from(russh::keys::ssh_key::private::Ed25519Keypair::from_seed(&seed2));

        russh::keys::known_hosts::learn_known_hosts_path(
            "203.0.113.10",
            22,
            k1.public_key(),
            &kh_path,
        )
        .unwrap();

        let res = russh::keys::known_hosts::check_known_hosts_path(
            "203.0.113.10",
            22,
            k2.public_key(),
            &kh_path,
        );
        assert!(matches!(res, Err(russh::keys::Error::KeyChanged { .. })));

        let _ = fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn doctor_checks_reverse_target_reachability() {
        let target_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let target_addr = target_listener.local_addr().unwrap();

        let mut cfg = Config::default();
        cfg.profiles.insert(
            "rev".to_string(),
            ProfileConfig {
                mode: TunnelMode::Reverse,
                ssh_host: "127.0.0.1".to_string(),
                ssh_port: 1,
                tunnel_port: None,
                tunnel_ports: vec![],
                ssh_user: "root".to_string(),
                identity_file: None,
                local_bind: target_addr.to_string(),
                remote_bind: "127.0.0.1:9000".to_string(),
                health_url: Some(format!("http://{target_addr}/")),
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

        let rep = run_doctor(Path::new("tether.toml"), &cfg, "rev", false).await;
        assert!(rep
            .checks
            .iter()
            .any(|c| c.name == "reverse_target" && c.status == CheckStatus::Pass));
    }

    #[tokio::test]
    async fn doctor_skip_network_passes_offline_without_connectivity() {
        let mut cfg = Config::default();
        cfg.profiles.insert(
            "pre".to_string(),
            ProfileConfig {
                mode: TunnelMode::Reverse,
                ssh_host: "nonexistent.invalid".to_string(),
                ssh_port: 8080,
                tunnel_port: None,
                tunnel_ports: vec![],
                ssh_user: "root".to_string(),
                identity_file: None,
                local_bind: "eliseo.defensoria.gov.co:80".to_string(),
                remote_bind: "127.0.0.1:9000".to_string(),
                health_url: Some("http://172.31.75.151/visionweb/login.php".to_string()),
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
        let rep = run_doctor(Path::new("tether.toml"), &cfg, "pre", true).await;
        assert!(rep.ok);
        assert!(rep
            .checks
            .iter()
            .any(|c| c.name == "network_mode" && c.status == CheckStatus::Pass));
    }

    #[test]
    fn actionable_stderr_captures_exit_on_forward_failure() {
        assert!(is_actionable_stderr_line(
            "Error: ExitOnForwardFailure: tcpip-forward rechazado para 127.0.0.1:9000: The request was rejected by the other party"
        ));
        assert!(!is_actionable_stderr_line(
            "2026-12-17T16:36:50Z INFO Sesión SSH autenticada (-N, sin shell)"
        ));
    }

    #[test]
    fn existing_live_supervisor_guard_detects_running_pid() {
        let tmp_dir = std::env::temp_dir().join(format!(
            "tetherctl-sup-guard-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&tmp_dir);
        let store = StateStore::with_dir(tmp_dir.clone());
        let my_pid = std::process::id();

        let state = ProfileRuntimeState {
            profile: "test-prof".to_string(),
            mode: TunnelMode::Reverse,
            local_bind: "198.51.100.20:80".to_string(),
            remote_bind: "127.0.0.1:9000".to_string(),
            ssh_host: "203.0.113.10".to_string(),
            ssh_port: 8080,
            active_tunnel_port: Some(8080),
            control_channel_connected: false,
            remote_endpoint_name: None,
            state: TunnelState::Running,
            supervisor_pid: Some(my_pid),
            tunnel_pid: None,
            started_at: Some(Utc::now()),
            session_ended_at: None,
            updated_at: Utc::now(),
            restart_count: 0,
            consecutive_failures: 0,
            last_health: None,
            latency_history: vec![],
            recent_errors: vec![],
        };
        store.save_state(&state).unwrap();

        assert_eq!(
            check_existing_live_supervisor(&store, "test-prof", my_pid.wrapping_add(1)),
            Some(my_pid)
        );
        assert_eq!(
            check_existing_live_supervisor(&store, "test-prof", my_pid),
            None
        );

        let mut stopped = state;
        stopped.state = TunnelState::Stopped;
        store.save_state(&stopped).unwrap();
        assert_eq!(
            check_existing_live_supervisor(&store, "test-prof", my_pid.wrapping_add(1)),
            None
        );

        let _ = fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn supervisor_lockfile_prevents_duplicate_instance() {
        let tmp_dir = std::env::temp_dir().join(format!(
            "tetherctl-lock-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&tmp_dir);
        let store = StateStore::with_dir(tmp_dir.clone());
        let my_pid = std::process::id();

        let lock = SupervisorLock::acquire(&store, "lock-prof", my_pid)
            .unwrap()
            .expect("Primer lock debe adquirirse");
        assert!(store.lock_path("lock-prof").exists());

        // Another simulated PID must be rejected cleanly (Ok(None)).
        let second = SupervisorLock::acquire(&store, "lock-prof", my_pid.wrapping_add(1)).unwrap();
        assert!(second.is_none());

        drop(lock);
        assert!(!store.lock_path("lock-prof").exists());

        let _ = fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn supervisor_captures_worker_stderr_tail_on_exit_and_hydrates_agent_channel() {
        let mut runtime = ProfileRuntimeState {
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
            supervisor_pid: Some(std::process::id()),
            tunnel_pid: None,
            started_at: Some(Utc::now()),
            session_ended_at: None,
            updated_at: Utc::now(),
            restart_count: 0,
            consecutive_failures: 0,
            last_health: None,
            latency_history: vec![],
            recent_errors: vec![],
        };

        runtime.push_error_with_stderr(
            "Proceso SSH terminó inesperadamente (exit code: 1)".to_string(),
            vec![
                "Error: ExitOnForwardFailure: tcpip-forward rechazado para 127.0.0.1:9000"
                    .to_string(),
                "Authorization: Bearer topsecret".to_string(),
            ],
        );
        assert_eq!(runtime.recent_errors.len(), 1);
        assert_eq!(runtime.recent_errors[0].stderr_tail.len(), 2);
        assert!(runtime.recent_errors[0].stderr_tail[0].contains("ExitOnForwardFailure"));
        assert!(!runtime.recent_errors[0].stderr_tail[1].contains("topsecret"));

        let agent_connected = crate::agent::AgentRuntimeState {
            name: "guajira-win".to_string(),
            listen: "127.0.0.1:9010".to_string(),
            control_port: 9010,
            ssh_host: "203.0.113.10".to_string(),
            active_ssh_port: Some(8080),
            connected: true,
            pid: Some(std::process::id()),
            last_error: None,
            updated_at: Utc::now(),
        };
        assert!(effective_control_channel_connected(
            &runtime,
            Some(&agent_connected)
        ));
    }

    #[tokio::test]
    async fn doctor_skip_network_detects_insecure_agent_token_permissions() {
        let tmp = std::env::temp_dir().join(format!(
            "tetherctl-doctor-tok-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&tmp);
        let keys_dir = tmp.join("keys");
        fs::create_dir_all(&keys_dir).unwrap();

        let key_path = keys_dir.join("id_ed25519");
        fs::write(&key_path, "-----BEGIN OPENSSH PRIVATE KEY-----\ntest\n").unwrap();
        let kh_path = tmp.join("known_hosts");
        fs::write(&kh_path, "203.0.113.10 ssh-ed25519 AAAA\n").unwrap();
        let token_path = tmp.join("agent.token");
        let secret = "mi-secreto-no-filtrar-en-doctor";
        fs::write(&token_path, format!("{secret}\n")).unwrap();

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&key_path, fs::Permissions::from_mode(0o600)).unwrap();
            fs::set_permissions(&token_path, fs::Permissions::from_mode(0o644)).unwrap();
        }

        let mut cfg = Config::default();
        cfg.profiles.insert(
            "lab-check".to_string(),
            ProfileConfig {
                mode: TunnelMode::Reverse,
                ssh_host: "203.0.113.10".to_string(),
                ssh_port: 443,
                tunnel_port: None,
                tunnel_ports: vec![443, 8080, 22],
                ssh_user: "root".to_string(),
                identity_file: Some(key_path.display().to_string()),
                local_bind: "198.51.100.20:80".to_string(),
                remote_bind: "127.0.0.1:9000".to_string(),
                health_url: None,
                check_interval_secs: 60,
                max_failures: 3,
                backend: SshBackend::Russh,
                known_hosts_file: Some(kh_path.display().to_string()),
                cloud_ttl_hours: 0,
                auto_destroy_on_stop: false,
                label_prefix: "tether".to_string(),
                cloud_region: None,
                cloud_plan: None,
                cloud_os: None,
                duckdns_domain: None,
                remote_agent: None,
                max_cost_usd: None,
                keepalive_jitter_secs: 15,
                proxy_command: None,
            },
        );
        let cfg_path = tmp.join("tether.toml");
        cfg.save(&cfg_path).unwrap();

        #[cfg(unix)]
        {
            let rep_bad = run_doctor(&cfg_path, &cfg, "lab-check", true).await;
            assert!(!rep_bad.ok);
            let tok_chk = rep_bad
                .checks
                .iter()
                .find(|c| c.name == "agent_token_file")
                .expect("Debe existir check agent_token_file");
            assert_eq!(tok_chk.status, CheckStatus::Fail);
            assert!(!tok_chk.detail.contains(secret));

            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&token_path, fs::Permissions::from_mode(0o600)).unwrap();
        }

        let rep_ok = run_doctor(&cfg_path, &cfg, "lab-check", true).await;
        assert!(rep_ok.ok);
        let tok_chk_ok = rep_ok
            .checks
            .iter()
            .find(|c| c.name == "agent_token_file")
            .expect("Debe existir check agent_token_file");
        assert_eq!(tok_chk_ok.status, CheckStatus::Pass);
        assert!(!tok_chk_ok.detail.contains(secret));
        assert!(rep_ok.checks.iter().any(|c| c.name == "known_hosts"));

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn rotate_log_file_now_rotates_and_sets_0600() {
        let tmp = std::env::temp_dir().join(format!("tetherctl-rotnow-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();

        let log_path = tmp.join("tetherctl.log");
        fs::write(&log_path, "linea log vieja\n").unwrap();
        let rep = rotate_log_file_now(&log_path).unwrap();
        assert!(rep.rotated);
        assert!(rep.previous_bytes > 0);
        assert!(tmp.join("tetherctl.log.1").exists());
        assert_eq!(fs::read_to_string(&log_path).unwrap(), "");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&log_path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn repair_profile_cleans_stale_lock_backs_up_corrupt_state_and_reconciles_dead_pid() {
        let tmp = std::env::temp_dir().join(format!("tetherctl-repair-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let state_dir = tmp.join("state");
        fs::create_dir_all(&state_dir).unwrap();

        let kh_path = tmp.join("known_hosts");
        fs::write(
            &kh_path,
            "[203.0.113.10]:8080 ssh-ed25519 AAAA\n[198.51.100.2]:22 ssh-ed25519 BBBB\n",
        )
        .unwrap();

        let prof = ProfileConfig {
            mode: TunnelMode::Reverse,
            ssh_host: "203.0.113.10".to_string(),
            ssh_port: 8080,
            tunnel_port: None,
            tunnel_ports: vec![8080, 443],
            ssh_user: "root".to_string(),
            identity_file: None,
            local_bind: "172.31.75.151:80".to_string(),
            remote_bind: "127.0.0.1:9000".to_string(),
            health_url: None,
            check_interval_secs: 60,
            max_failures: 3,
            keepalive_jitter_secs: 15,
            proxy_command: None,
            backend: SshBackend::Russh,
            known_hosts_file: Some(kh_path.display().to_string()),
            cloud_ttl_hours: 0,
            auto_destroy_on_stop: false,
            max_cost_usd: None,
            label_prefix: "tether".to_string(),
            cloud_region: None,
            cloud_plan: None,
            cloud_os: None,
            remote_agent: None,
            duckdns_domain: None,
        };

        let store = StateStore::with_dir(state_dir.clone());
        fs::write(store.lock_path("lab-rev"), "999999999\n").unwrap();
        fs::write(store.state_path("lab-rev"), "{corrupt-json").unwrap();

        let dry = repair_profile_in_dir(&tmp, "lab-rev", &prof, true, false).unwrap();
        assert!(dry.dry_run);
        assert!(store.lock_path("lab-rev").exists());
        assert!(store.state_path("lab-rev").exists());
        assert!(dry.findings.iter().any(|f| f.kind == "stale_lockfile"));
        assert!(dry.findings.iter().any(|f| f.kind == "corrupt_profile_state"));

        let applied = repair_profile_in_dir(&tmp, "lab-rev", &prof, true, true).unwrap();
        assert!(!applied.dry_run);
        assert!(applied.healthy_after);
        assert!(!store.lock_path("lab-rev").exists());
        assert!(!store.state_path("lab-rev").exists());
        assert!(state_dir.join("lab-rev.json.bak").exists());
        assert!(tmp.join("known_hosts.bak").exists());
        let kh_after = fs::read_to_string(&kh_path).unwrap();
        assert!(!kh_after.contains("203.0.113.10"));
        assert!(kh_after.contains("198.51.100.2"));

        // Scenario 2: dead PID + agent.json drift reconciliation.
        let ag_store = crate::agent::AgentStateStore::new(state_dir.clone());
        ag_store
            .save_state(&crate::agent::AgentRuntimeState {
                name: "endpoint-test".to_string(),
                listen: "127.0.0.1:9010".to_string(),
                control_port: 9010,
                ssh_host: "203.0.113.10".to_string(),
                active_ssh_port: Some(8080),
                connected: true,
                pid: Some(std::process::id()),
                last_error: None,
                updated_at: Utc::now(),
            })
            .unwrap();
        let mut stale_state = load_or_default_state(&store, "lab-rev", &prof);
        stale_state.state = TunnelState::Running;
        stale_state.supervisor_pid = Some(999_999_999);
        stale_state.control_channel_connected = false;
        store.save_state(&stale_state).unwrap();

        let rec = repair_profile_in_dir(&tmp, "lab-rev", &prof, false, true).unwrap();
        assert!(rec.findings.iter().any(|f| f.kind == "dead_pid_state_drift"));
        assert!(rec.findings.iter().any(|f| f.kind == "agent_channel_drift"));
        let after_st = store.load_state("lab-rev").unwrap();
        assert_eq!(after_st.state, TunnelState::Stopped);
        assert!(after_st.supervisor_pid.is_none());
        assert!(after_st.control_channel_connected);

        let _ = fs::remove_dir_all(&tmp);
    }
}
