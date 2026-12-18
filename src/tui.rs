use std::collections::BTreeMap;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use anyhow::Result;
use chrono::Utc;
use crossterm::event::{
    self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEvent, KeyEventKind,
    KeyModifiers, MouseEvent, MouseEventKind,
};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Block, BorderType, Borders, Cell, Clear, Gauge, List, ListItem, ListState, Paragraph, Row,
    Sparkline, Table, Wrap,
};
use ratatui_textarea::TextArea;
use serde_json::Value;
use throbber_widgets_tui::{CLOCK, Throbber, ThrobberState, WhichUse};
use tokio::sync::mpsc;
use tui_popup::Popup;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use crate::agent::{AgentRuntimeState, AgentStateStore};
use crate::cloud::{
    BILLING_WARNING, CloudInstanceState, CloudStateStore, build_vultr_provider,
    cfg_control_ports_for_profile, cloud_create_with_provider, cloud_destroy_with_provider,
    cloud_reap_with_provider, cloud_recreate_with_provider, cloud_update_dns, session_start,
};
use crate::config::{Config, ProfileConfig, SshBackend, TunnelMode, parse_host_port};
use crate::diag::{
    DiagSnapshot, collect_diag_snapshot, export_diag_bundle, import_diag_bundle,
};
use crate::health::{check_health, sanitize_text};
use crate::remote::{call_remote_rpc, list_configured_endpoints, resolve_remote_target};
use crate::report::{build_report, render_markdown, write_reports};
use crate::service::{
    ServiceKind, ServiceSpec, check_install_service_profile_conflict, install_service,
    render_service_definition, render_service_summary, uninstall_service,
};
use crate::supervisor::{
    CheckStatus, DoctorReport, ProfileRuntimeState, StateStore, TunnelState, clean_local_state,
    format_duration, load_or_default_state, read_recent_log_lines, run_doctor,
    spawn_detached_supervisor, stop_profile_tunnel, wait_for_remote_bind,
};

struct TerminalGuard;

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = execute!(io::stdout(), DisableMouseCapture, LeaveAlternateScreen);
        let _ = disable_raw_mode();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FocusPanel {
    Profiles,
    Endpoints,
    Cloud,
    Tunnels,
    Logs,
}

impl FocusPanel {
    fn next(self) -> Self {
        match self {
            FocusPanel::Profiles => FocusPanel::Endpoints,
            FocusPanel::Endpoints => FocusPanel::Cloud,
            FocusPanel::Cloud => FocusPanel::Tunnels,
            FocusPanel::Tunnels => FocusPanel::Logs,
            FocusPanel::Logs => FocusPanel::Profiles,
        }
    }

    fn prev(self) -> Self {
        match self {
            FocusPanel::Profiles => FocusPanel::Logs,
            FocusPanel::Endpoints => FocusPanel::Profiles,
            FocusPanel::Cloud => FocusPanel::Endpoints,
            FocusPanel::Tunnels => FocusPanel::Cloud,
            FocusPanel::Logs => FocusPanel::Tunnels,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LogLevelFilter {
    All,
    Info,
    Warn,
    Error,
}

impl LogLevelFilter {
    fn next(self) -> Self {
        match self {
            LogLevelFilter::All => LogLevelFilter::Info,
            LogLevelFilter::Info => LogLevelFilter::Warn,
            LogLevelFilter::Warn => LogLevelFilter::Error,
            LogLevelFilter::Error => LogLevelFilter::All,
        }
    }

    fn label(self) -> &'static str {
        match self {
            LogLevelFilter::All => "TODOS",
            LogLevelFilter::Info => "INFO",
            LogLevelFilter::Warn => "WARN",
            LogLevelFilter::Error => "ERROR",
        }
    }

    fn matches(self, line: &str) -> bool {
        let upper = line.to_ascii_uppercase();
        match self {
            LogLevelFilter::All => true,
            LogLevelFilter::Info => {
                upper.contains("INFO") || upper.contains("WARN") || upper.contains("ERROR")
            }
            LogLevelFilter::Warn => upper.contains("WARN") || upper.contains("ERROR"),
            LogLevelFilter::Error => upper.contains("ERROR"),
        }
    }
}

#[derive(Debug, Clone)]
struct RemoteEndpointStatus {
    connected: bool,
    state_label: String,
    pid: Option<u32>,
    uptime: String,
    http_status: String,
}

#[derive(Debug, Clone)]
enum EndpointSelection {
    Local,
    Remote(String),
}

#[derive(Debug, Clone)]
struct RemoteAdminBatch {
    endpoint: String,
    profile: String,
    local_bind: Option<String>,
    health_url: Option<String>,
    tunnel_ports_json: Option<String>,
    forget_host_key: Option<String>,
    summary: String,
}

enum ModalKind {
    ConfirmDestroy {
        profile: String,
        instance_id: Option<String>,
        remote_endpoint: Option<String>,
        step: u8,
    },
    ConfirmCreate {
        profile: String,
        exists: bool,
    },
    ConfirmPanic {
        active_tunnels: usize,
        ephemeral_clouds: usize,
    },
    ConfirmQuit {
        active_count: usize,
    },
    ReportViewer {
        title: String,
        profile_name: Option<String>,
        lines: Vec<String>,
        scroll: usize,
    },
    DoctorResult {
        title: String,
        lines: Vec<(String, Color)>,
        scroll: usize,
    },
    DiagViewer {
        title: String,
        snapshot: Box<DiagSnapshot>,
        remote_endpoint: Option<String>,
        active_tab: usize,
        scroll: usize,
    },
    CommandPalette {
        query: String,
        selected: usize,
    },
    ConfirmClean {
        profile: String,
    },
    ConfirmReap {
        prefix: String,
    },
    ConfirmRemoteAdmin {
        endpoint: String,
        method: &'static str,
        params: Value,
        summary: String,
    },
    ConfirmRemoteAdminBatch(RemoteAdminBatch),
    RemoteAdminEditor {
        endpoint: String,
        field_idx: usize,
        fields: Vec<(&'static str, TextArea<'static>)>,
        validation_err: Option<String>,
    },
    ServiceWizard {
        remote_endpoint: Option<String>,
        profile: String,
        kind: ServiceKind,
        system_scope: bool,
        preview_lines: Vec<String>,
        scroll: usize,
    },
    ProfileEditor {
        profile_name: String,
        field_idx: usize,
        fields: Vec<(&'static str, TextArea<'static>)>,
        validation_err: Option<String>,
    },
    NewProfileWizard {
        field_idx: usize,
        fields: Vec<(&'static str, TextArea<'static>)>,
        validation_err: Option<String>,
    },
    Help,
    Error {
        title: String,
        body: String,
    },
    ProfileDetail {
        profile: String,
    },
}

enum TuiEvent {
    Progress(String),
    RemotePolled(BTreeMap<String, RemoteEndpointStatus>),
    ShowDoctor {
        title: String,
        lines: Vec<(String, Color)>,
    },
    ShowDiag {
        title: String,
        snapshot: Box<DiagSnapshot>,
        remote_endpoint: Option<String>,
    },
    ShowViewer {
        title: String,
        profile_name: Option<String>,
        lines: Vec<String>,
    },
    OpFinished {
        ok_msg: Option<String>,
        err_msg: Option<String>,
        refresh: bool,
    },
}

struct ProfileView {
    name: String,
    config: crate::config::ProfileConfig,
    runtime: ProfileRuntimeState,
    cloud: Option<CloudInstanceState>,
}

struct AppState {
    config_path: PathBuf,
    cfg: Config,
    filter_profile: Option<String>,
    refresh_secs: u64,
    profiles: Vec<ProfileView>,
    list_state: ListState,
    endpoint_list_state: ListState,
    agent_state: Option<AgentRuntimeState>,
    remote_statuses: BTreeMap<String, RemoteEndpointStatus>,
    remote_poll_inflight: bool,
    focus: FocusPanel,
    log_filter: LogLevelFilter,
    log_search: String,
    searching_logs: bool,
    log_scroll: usize,
    log_follow: bool,
    log_viewport_height: usize,
    app_logs: Vec<String>,
    file_logs: Vec<String>,
    logs_cleared_at: usize,
    busy_label: Option<String>,
    toast: Option<(String, Color, Instant)>,
    throbber_state: ThrobberState,
    modal: Option<ModalKind>,
    tx: mpsc::UnboundedSender<TuiEvent>,
}

struct PaletteCmd {
    id: &'static str,
    label: &'static str,
    shortcut: &'static str,
    desc: &'static str,
}

const PALETTE_COMMANDS: &[PaletteCmd] = &[
    PaletteCmd {
        id: "start",
        label: "Iniciar túnel",
        shortcut: "s",
        desc: "Arranca el túnel seleccionado (local o remoto)",
    },
    PaletteCmd {
        id: "attach",
        label: "Conectar attach (-L)",
        shortcut: "a",
        desc: "Espera a que el VPS exponga remote_bind y abre el salto local",
    },
    PaletteCmd {
        id: "stop",
        label: "Detener túnel",
        shortcut: "x",
        desc: "Detiene el túnel seleccionado (local o remoto)",
    },
    PaletteCmd {
        id: "session-start",
        label: "Sesión completa",
        shortcut: "S",
        desc: "Crea instancia si falta + inicia túnel + health check",
    },
    PaletteCmd {
        id: "health",
        label: "Health check",
        shortcut: "h",
        desc: "Sonda HTTP/TCP local o remota sin exponer secretos",
    },
    PaletteCmd {
        id: "doctor",
        label: "Diagnóstico preflight",
        shortcut: "D",
        desc: "Verifica config, llaves, DNS, TCP y cloud (Local o Remoto)",
    },
    PaletteCmd {
        id: "diag",
        label: "Snapshot diagnóstico",
        shortcut: "g",
        desc: "Abre visor con pestañas diag (Local o Remoto)",
    },
    PaletteCmd {
        id: "diag-export",
        label: "Exportar / Pull diag",
        shortcut: "-",
        desc: "Exporta tar.gz local o descarga diag_pull del endpoint remoto",
    },
    PaletteCmd {
        id: "remote-probe",
        label: "Probar destino remoto",
        shortcut: "-",
        desc: "Ejecuta probe_target dentro del endpoint remoto",
    },
    PaletteCmd {
        id: "remote-network",
        label: "Red del endpoint remoto",
        shortcut: "-",
        desc: "Muestra interfaces, rutas, DNS y salto VPS del remoto",
    },
    PaletteCmd {
        id: "remote-edit",
        label: "Remediar endpoint remoto",
        shortcut: "E",
        desc: "Edita local_bind, health_url, tunnel_ports o known_hosts vía RPC",
    },
    PaletteCmd {
        id: "remote-reload",
        label: "Recargar config remota",
        shortcut: "-",
        desc: "Envía reload_config al agente remoto (allow_remote_admin)",
    },
    PaletteCmd {
        id: "remote-restart",
        label: "Reiniciar perfil remoto",
        shortcut: "-",
        desc: "Envía restart_profile al agente remoto (allow_remote_admin)",
    },
    PaletteCmd {
        id: "remote-restart-agent",
        label: "Reiniciar agente remoto",
        shortcut: "-",
        desc: "Reconecta el canal de control del agente remoto vía RPC",
    },
    PaletteCmd {
        id: "service-manager",
        label: "Servicios SO (preview)",
        shortcut: "I",
        desc: "Vista previa systemd/Task Scheduler + instalar o desinstalar",
    },
    PaletteCmd {
        id: "cloud-create",
        label: "Crear / Recrear cloud",
        shortcut: "c",
        desc: "Aprovisiona o recrea la instancia Vultr del perfil",
    },
    PaletteCmd {
        id: "cloud-destroy",
        label: "Destruir cloud",
        shortcut: "d",
        desc: "Destruye instancia (local o remoto) y detiene cobro",
    },
    PaletteCmd {
        id: "cloud-reap",
        label: "Limpiar huérfanas cloud",
        shortcut: "-",
        desc: "Destruye instancias Vultr con el prefijo sin estado local",
    },
    PaletteCmd {
        id: "cloud-dns",
        label: "Actualizar DuckDNS",
        shortcut: "u",
        desc: "Actualiza el dominio DuckDNS con la IP actual del perfil",
    },
    PaletteCmd {
        id: "remote-logs",
        label: "Ver logs remotos",
        shortcut: "L",
        desc: "Trae últimas 80 líneas del agente remoto seleccionado",
    },
    PaletteCmd {
        id: "report",
        label: "Visor / Exportar reporte",
        shortcut: "R",
        desc: "Abre reporte Markdown; 'y' copia y 'w' guarda MD+JSON",
    },
    PaletteCmd {
        id: "new-profile",
        label: "Nuevo perfil (wizard)",
        shortcut: "n",
        desc: "Asistente validado para crear un perfil en tether.toml",
    },
    PaletteCmd {
        id: "edit-profile",
        label: "Editar perfil actual",
        shortcut: "e",
        desc: "Edita los parámetros del perfil seleccionado y guarda",
    },
    PaletteCmd {
        id: "clean",
        label: "Limpiar estado/logs locales",
        shortcut: "-",
        desc: "Borra JSON de estado y logs rotados del perfil (sin tocar cloud)",
    },
    PaletteCmd {
        id: "panic",
        label: "Botón de pánico",
        shortcut: "P",
        desc: "Detiene todos los túneles y destruye instancias efímeras",
    },
    PaletteCmd {
        id: "refresh",
        label: "Refrescar estado",
        shortcut: "r",
        desc: "Actualiza métricas locales y sondea endpoints remotos",
    },
    PaletteCmd {
        id: "check-update",
        label: "Comprobar actualización",
        shortcut: "-",
        desc: "Consulta GitHub Releases para ver si hay una versión nueva",
    },
    PaletteCmd {
        id: "help",
        label: "Ayuda y atajos",
        shortcut: "?",
        desc: "Muestra la guía rápida de teclado y ratón",
    },
];

fn filter_palette_commands(query: &str) -> Vec<&'static PaletteCmd> {
    let q = query.trim().to_ascii_lowercase();
    PALETTE_COMMANDS
        .iter()
        .filter(|cmd| {
            q.is_empty()
                || cmd.id.to_ascii_lowercase().contains(&q)
                || cmd.label.to_ascii_lowercase().contains(&q)
                || cmd.desc.to_ascii_lowercase().contains(&q)
        })
        .collect()
}

impl AppState {
    fn refresh_data(&mut self) {
        let tunnel_store = StateStore::default_store();
        let cloud_store = CloudStateStore::default_store();

        let selected_name = self.selected_profile_name().map(str::to_string);
        self.profiles = self
            .cfg
            .profiles
            .iter()
            .filter(|(name, _)| self.filter_profile.as_deref().is_none_or(|f| f == name.as_str()))
            .map(|(name, prof)| ProfileView {
                name: name.clone(),
                config: prof.clone(),
                runtime: load_or_default_state(&tunnel_store, name, prof),
                cloud: cloud_store.load_state(name),
            })
            .collect();

        if self.profiles.is_empty() {
            self.list_state.select(None);
        } else if let Some(prev) = selected_name
            && let Some(pos) = self.profiles.iter().position(|p| p.name == prev)
        {
            self.list_state.select(Some(pos));
        } else if self.list_state.selected().is_none_or(|i| i >= self.profiles.len()) {
            self.list_state.select(Some(0));
        }

        self.agent_state = AgentStateStore::default_store().load_state();

        let ep_len = self.endpoint_entries().len();
        if self.endpoint_list_state.selected().is_none_or(|i| i >= ep_len) {
            self.endpoint_list_state.select(Some(0));
        }

        self.file_logs = read_recent_log_lines(200);
    }

    fn set_toast(&mut self, msg: impl Into<String>, color: Color) {
        self.toast = Some((sanitize_text(&msg.into()), color, Instant::now()));
    }

    fn selected_profile(&self) -> Option<&ProfileView> {
        self.list_state
            .selected()
            .and_then(|idx| self.profiles.get(idx))
    }

    fn selected_profile_name(&self) -> Option<&str> {
        self.selected_profile().map(|p| p.name.as_str())
    }

    fn endpoint_entries(&self) -> Vec<(EndpointSelection, String)> {
        let mut items = vec![(EndpointSelection::Local, "Local".to_string())];
        for ep in list_configured_endpoints(&self.cfg) {
            items.push((EndpointSelection::Remote(ep.name.clone()), ep.name));
        }
        items
    }

    fn selected_endpoint(&self) -> EndpointSelection {
        let entries = self.endpoint_entries();
        self.endpoint_list_state
            .selected()
            .and_then(|i| entries.get(i))
            .map(|(sel, _)| sel.clone())
            .unwrap_or(EndpointSelection::Local)
    }

    fn push_app_log(&mut self, msg: impl Into<String>) {
        self.push_app_log_level("INFO", msg);
    }

    fn push_app_log_level(&mut self, level: &str, msg: impl Into<String>) {
        let ts = Utc::now().format("%Y-%m-%dT%H:%M:%S%.6fZ");
        let clean = sanitize_text(&msg.into());
        self.app_logs.push(format!("{ts} {level:<5} {clean}"));
        if self.app_logs.len() > 200 {
            let drain = self.app_logs.len() - 200;
            self.app_logs.drain(0..drain);
        }
    }

    fn visible_logs(&self) -> Vec<String> {
        let mut combined: Vec<String> = self
            .file_logs
            .iter()
            .chain(self.app_logs.iter())
            .cloned()
            .collect();
        if self.logs_cleared_at < combined.len() {
            combined = combined.split_off(self.logs_cleared_at);
        } else if self.logs_cleared_at > 0 && combined.len() <= self.logs_cleared_at {
            combined.clear();
        }
        let mut indexed: Vec<(String, usize, String)> = combined
            .into_iter()
            .map(|l| sanitize_text(&l))
            .filter(|l| !l.trim().is_empty())
            .filter(|l| self.log_filter.matches(l))
            .filter(|l| {
                self.log_search.is_empty()
                    || l.to_ascii_lowercase()
                        .contains(&self.log_search.to_ascii_lowercase())
            })
            .enumerate()
            .map(|(idx, line)| (extract_log_sort_key(&line), idx, line))
            .collect();
        // Order oldest events first and newest events at the bottom (console style).
        indexed.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        indexed.into_iter().map(|(_, _, line)| line).collect()
    }

    fn active_tunnel_count(&self) -> usize {
        self.profiles
            .iter()
            .filter(|p| p.runtime.state != TunnelState::Stopped)
            .count()
    }

    fn total_estimated_cost_usd(&self) -> f64 {
        let now = Utc::now();
        let sum: f64 = self
            .profiles
            .iter()
            .filter_map(|p| p.cloud.as_ref().map(|c| c.estimated_cost_usd(now)))
            .sum();
        sanitize_display_cost(sum)
    }
}

/// Launch full-screen modern interactive TUI (default mode when `tetherctl` is run with no args).
pub async fn run_tui(
    config_path: PathBuf,
    cfg: Config,
    filter_profile: Option<String>,
    refresh_secs: u64,
) -> Result<()> {
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = execute!(io::stdout(), DisableMouseCapture, LeaveAlternateScreen);
        let _ = disable_raw_mode();
        default_hook(info);
    }));

    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen, EnableMouseCapture)?;
    let _guard = TerminalGuard;

    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;
    terminal.clear()?;

    let (tx, mut rx) = mpsc::unbounded_channel::<TuiEvent>();
    let mut app = AppState {
        config_path,
        cfg,
        filter_profile,
        refresh_secs: refresh_secs.max(1),
        profiles: Vec::new(),
        list_state: ListState::default(),
        endpoint_list_state: ListState::default(),
        agent_state: None,
        remote_statuses: BTreeMap::new(),
        remote_poll_inflight: false,
        focus: FocusPanel::Profiles,
        log_filter: LogLevelFilter::All,
        log_search: String::new(),
        searching_logs: false,
        log_scroll: 0,
        log_follow: true,
        log_viewport_height: 6,
        app_logs: Vec::new(),
        file_logs: Vec::new(),
        logs_cleared_at: 0,
        busy_label: None,
        toast: None,
        throbber_state: ThrobberState::default(),
        modal: None,
        tx,
    };
    app.refresh_data();
    if app.profiles.is_empty() {
        app.modal = Some(build_new_profile_wizard());
        app.push_app_log("Sin perfiles previos: completa el asistente para crear tu primer perfil.");
    } else {
        app.push_app_log(
            concat!(
                "TUI v",
                env!("CARGO_PKG_VERSION"),
                " lista. ':' paleta de comandos | '?' ayuda | 'n' nuevo | 'D' doctor."
            ),
        );
    }
    spawn_remote_poll(&mut app);

    let refresh_interval = Duration::from_secs(app.refresh_secs);
    let remote_interval = Duration::from_secs(10);
    let mut last_refresh = Instant::now();
    let mut last_remote_poll = Instant::now();
    let mut last_tick = Instant::now();

    loop {
        while let Ok(ev) = rx.try_recv() {
            match ev {
                TuiEvent::Progress(msg) => {
                    app.busy_label = Some(msg.clone());
                    app.push_app_log(msg);
                }
                TuiEvent::RemotePolled(map) => {
                    app.remote_poll_inflight = false;
                    app.remote_statuses = map;
                }
                TuiEvent::ShowDoctor { title, lines } => {
                    app.busy_label = None;
                    app.modal = Some(ModalKind::DoctorResult {
                        title,
                        lines,
                        scroll: 0,
                    });
                }
                TuiEvent::ShowDiag {
                    title,
                    snapshot,
                    remote_endpoint,
                } => {
                    app.busy_label = None;
                    app.modal = Some(ModalKind::DiagViewer {
                        title,
                        snapshot,
                        remote_endpoint,
                        active_tab: 0,
                        scroll: 0,
                    });
                }
                TuiEvent::ShowViewer {
                    title,
                    profile_name,
                    lines,
                } => {
                    app.busy_label = None;
                    app.modal = Some(ModalKind::ReportViewer {
                        title,
                        profile_name,
                        lines,
                        scroll: 0,
                    });
                }
                TuiEvent::OpFinished {
                    ok_msg,
                    err_msg,
                    refresh,
                } => {
                    app.busy_label = None;
                    if let Some(msg) = ok_msg {
                        app.set_toast(msg.clone(), Color::Green);
                        app.push_app_log(msg);
                    }
                    if let Some(err) = err_msg {
                        let clean = sanitize_text(&err);
                        app.set_toast(clean.clone(), Color::Red);
                        app.push_app_log_level("ERROR", clean.clone());
                        app.modal = Some(ModalKind::Error {
                            title: "Error en operación".to_string(),
                            body: clean,
                        });
                    }
                    if refresh {
                        app.refresh_data();
                    }
                }
            }
        }

        if last_tick.elapsed() >= Duration::from_millis(120) {
            if app.busy_label.is_some() {
                app.throbber_state.calc_next();
            }
            last_tick = Instant::now();
        }

        if last_refresh.elapsed() >= refresh_interval {
            app.refresh_data();
            last_refresh = Instant::now();
        }

        if last_remote_poll.elapsed() >= remote_interval {
            spawn_remote_poll(&mut app);
            last_remote_poll = Instant::now();
        }

        terminal.draw(|frame| draw_ui(frame, &mut app))?;

        if event::poll(Duration::from_millis(80))? {
            match event::read()? {
                Event::Key(key) if key.kind == KeyEventKind::Press => {
                    if handle_key(&mut app, key) {
                        break;
                    }
                }
                Event::Mouse(mouse) => handle_mouse(&mut app, mouse),
                _ => {}
            }
        }
    }

    Ok(())
}

fn handle_mouse(app: &mut AppState, mouse: MouseEvent) {
    let up = match mouse.kind {
        MouseEventKind::ScrollUp => true,
        MouseEventKind::ScrollDown => false,
        _ => return,
    };

    match &mut app.modal {
        Some(ModalKind::ReportViewer { lines, scroll, .. }) => {
            if up {
                *scroll = scroll.saturating_sub(2);
            } else {
                *scroll = scroll.saturating_add(2).min(lines.len().saturating_sub(1));
            }
            return;
        }
        Some(ModalKind::DoctorResult { lines, scroll, .. }) => {
            if up {
                *scroll = scroll.saturating_sub(1);
            } else {
                *scroll = scroll.saturating_add(1).min(lines.len().saturating_sub(1));
            }
            return;
        }
        Some(ModalKind::DiagViewer {
            snapshot,
            active_tab,
            scroll,
            ..
        }) => {
            let max_idx = build_diag_tab_lines(snapshot, *active_tab)
                .len()
                .saturating_sub(1);
            if up {
                *scroll = scroll.saturating_sub(2);
            } else {
                *scroll = scroll.saturating_add(2).min(max_idx);
            }
            return;
        }
        Some(ModalKind::ServiceWizard {
            preview_lines,
            scroll,
            ..
        }) => {
            if up {
                *scroll = scroll.saturating_sub(1);
            } else {
                *scroll = scroll
                    .saturating_add(1)
                    .min(preview_lines.len().saturating_sub(1));
            }
            return;
        }
        Some(ModalKind::CommandPalette {
            query, selected, ..
        }) => {
            let count = filter_palette_commands(query).len();
            if count > 0 {
                *selected = if up {
                    if *selected == 0 { count - 1 } else { *selected - 1 }
                } else if *selected + 1 < count {
                    *selected + 1
                } else {
                    0
                };
            }
            return;
        }
        Some(_) => return,
        None => {}
    }

    match app.focus {
        FocusPanel::Logs => {
            let total = app.visible_logs().len();
            let (follow, top) = if up {
                apply_log_scroll_up(
                    total,
                    app.log_viewport_height,
                    app.log_follow,
                    app.log_scroll,
                    3,
                )
            } else {
                apply_log_scroll_down(
                    total,
                    app.log_viewport_height,
                    app.log_follow,
                    app.log_scroll,
                    3,
                )
            };
            app.log_follow = follow;
            app.log_scroll = top;
        }
        FocusPanel::Endpoints => {
            let len = app.endpoint_entries().len();
            if len > 0 {
                let cur = app.endpoint_list_state.selected().unwrap_or(0);
                let next = if up {
                    if cur == 0 { len - 1 } else { cur - 1 }
                } else if cur + 1 < len {
                    cur + 1
                } else {
                    0
                };
                app.endpoint_list_state.select(Some(next));
            }
        }
        _ => {
            let len = app.profiles.len();
            if len > 0 {
                let cur = app.list_state.selected().unwrap_or(0);
                let next = if up {
                    if cur == 0 { len - 1 } else { cur - 1 }
                } else if cur + 1 < len {
                    cur + 1
                } else {
                    0
                };
                app.list_state.select(Some(next));
            }
        }
    }
}

/// Returns `true` when the application should quit.
fn handle_key(app: &mut AppState, key: KeyEvent) -> bool {
    let code = key.code;
    let modifiers = key.modifiers;

    if code == KeyCode::Char('c') && modifiers.contains(KeyModifiers::CONTROL) {
        return true;
    }

    if app.searching_logs {
        match code {
            KeyCode::Esc | KeyCode::Enter => app.searching_logs = false,
            KeyCode::Backspace => {
                app.log_search.pop();
            }
            KeyCode::Char(ch) => app.log_search.push(ch),
            _ => {}
        }
        return false;
    }

    if app.modal.is_some() {
        return handle_modal_key(app, key);
    }

    match code {
        KeyCode::Char('q') => {
            let active = app.active_tunnel_count();
            if active > 0 {
                app.modal = Some(ModalKind::ConfirmQuit {
                    active_count: active,
                });
            } else {
                return true;
            }
        }
        KeyCode::Tab => app.focus = app.focus.next(),
        KeyCode::BackTab => app.focus = app.focus.prev(),
        KeyCode::Up | KeyCode::Char('k') => match app.focus {
            FocusPanel::Logs => {
                let total = app.visible_logs().len();
                let (follow, top) = apply_log_scroll_up(
                    total,
                    app.log_viewport_height,
                    app.log_follow,
                    app.log_scroll,
                    1,
                );
                app.log_follow = follow;
                app.log_scroll = top;
            }
            FocusPanel::Endpoints => {
                let len = app.endpoint_entries().len();
                if len > 0 {
                    let prev = match app.endpoint_list_state.selected() {
                        Some(0) | None => len - 1,
                        Some(i) => i - 1,
                    };
                    app.endpoint_list_state.select(Some(prev));
                }
            }
            _ => {
                if !app.profiles.is_empty() {
                    let prev = match app.list_state.selected() {
                        Some(0) | None => app.profiles.len() - 1,
                        Some(i) => i - 1,
                    };
                    app.list_state.select(Some(prev));
                }
            }
        },
        KeyCode::Down | KeyCode::Char('j') => match app.focus {
            FocusPanel::Logs => {
                let total = app.visible_logs().len();
                let (follow, top) = apply_log_scroll_down(
                    total,
                    app.log_viewport_height,
                    app.log_follow,
                    app.log_scroll,
                    1,
                );
                app.log_follow = follow;
                app.log_scroll = top;
            }
            FocusPanel::Endpoints => {
                let len = app.endpoint_entries().len();
                if len > 0 {
                    let next = match app.endpoint_list_state.selected() {
                        Some(i) if i + 1 < len => i + 1,
                        _ => 0,
                    };
                    app.endpoint_list_state.select(Some(next));
                }
            }
            _ => {
                if !app.profiles.is_empty() {
                    let next = match app.list_state.selected() {
                        Some(i) if i + 1 < app.profiles.len() => i + 1,
                        _ => 0,
                    };
                    app.list_state.select(Some(next));
                }
            }
        },
        KeyCode::End | KeyCode::Char('G') if app.focus == FocusPanel::Logs => {
            let total = app.visible_logs().len();
            let vh = app.log_viewport_height.max(1);
            app.log_follow = true;
            app.log_scroll = total.saturating_sub(vh);
        }
        KeyCode::Enter => {
            if let Some(name) = app.selected_profile_name().map(str::to_string) {
                app.modal = Some(ModalKind::ProfileDetail { profile: name });
            }
        }
        KeyCode::Char('r') => {
            app.refresh_data();
            spawn_remote_poll(app);
            app.push_app_log("Estado local y remoto refrescados.");
        }
        KeyCode::Char('s') => match app.selected_endpoint() {
            EndpointSelection::Remote(ep) => {
                let prof = app.selected_profile_name().map(str::to_string);
                spawn_remote_op(app, ep, "start", serde_json::json!({"profile": prof}));
            }
            EndpointSelection::Local => {
                if let Some(name) = app.selected_profile_name().map(str::to_string) {
                    spawn_start_tunnel_task(app, name);
                }
            }
        },
        KeyCode::Char('a') => {
            if let Some(name) = app.selected_profile_name().map(str::to_string) {
                spawn_attach_task(app, name);
            }
        }
        KeyCode::Char('x') => match app.selected_endpoint() {
            EndpointSelection::Remote(ep) => {
                let prof = app.selected_profile_name().map(str::to_string);
                spawn_remote_op(app, ep, "stop", serde_json::json!({"profile": prof}));
            }
            EndpointSelection::Local => {
                if let Some(name) = app.selected_profile_name().map(str::to_string) {
                    spawn_stop_tunnel_task(app, name);
                }
            }
        },
        KeyCode::Char('h') => match app.selected_endpoint() {
            EndpointSelection::Remote(ep) => {
                let prof = app.selected_profile_name().map(str::to_string);
                spawn_remote_op(app, ep, "health", serde_json::json!({"profile": prof}));
            }
            EndpointSelection::Local => {
                if let Some(view) = app.selected_profile() {
                    spawn_health_task(app, view.name.clone(), view.config.effective_health_url());
                }
            }
        },
        KeyCode::Char('c') => {
            if let Some(view) = app.selected_profile() {
                if app.cfg.cloud.is_none() {
                    app.modal = Some(ModalKind::Error {
                        title: "Cloud no configurado".to_string(),
                        body: "Agrega [cloud] en tether.toml para crear o recrear instancias."
                            .to_string(),
                    });
                } else {
                    app.modal = Some(ModalKind::ConfirmCreate {
                        profile: view.name.clone(),
                        exists: view.cloud.is_some(),
                    });
                }
            }
        }
        KeyCode::Char('d') => match app.selected_endpoint() {
            EndpointSelection::Remote(ep) => {
                let prof = app
                    .selected_profile_name()
                    .unwrap_or("lab-http")
                    .to_string();
                app.modal = Some(ModalKind::ConfirmDestroy {
                    profile: prof,
                    instance_id: None,
                    remote_endpoint: Some(ep),
                    step: 1,
                });
            }
            EndpointSelection::Local => {
                if let Some(view) = app.selected_profile() {
                    if view.cloud.is_none() {
                        app.modal = Some(ModalKind::Error {
                            title: "Sin instancia cloud".to_string(),
                            body: format!("El perfil '{}' no tiene instancia cloud.", view.name),
                        });
                    } else {
                        app.modal = Some(ModalKind::ConfirmDestroy {
                            profile: view.name.clone(),
                            instance_id: view.cloud.as_ref().map(|c| c.instance_id.clone()),
                            remote_endpoint: None,
                            step: 1,
                        });
                    }
                }
            }
        },
        KeyCode::Char('P') => {
            let active_tunnels = app.active_tunnel_count();
            let ephemeral_clouds = app
                .profiles
                .iter()
                .filter(|p| p.cloud.is_some() && p.config.is_ephemeral())
                .count();
            app.modal = Some(ModalKind::ConfirmPanic {
                active_tunnels,
                ephemeral_clouds,
            });
        }
        KeyCode::Char('R') => open_report_viewer_for_selected(app),
        KeyCode::Char('D') => trigger_doctor_action(app),
        KeyCode::Char('g') => trigger_diag_action(app),
        KeyCode::Char('S') => {
            if let Some(name) = app.selected_profile_name().map(str::to_string) {
                spawn_session_start_task(app, name);
            }
        }
        KeyCode::Char('u') => {
            if let Some(name) = app.selected_profile_name().map(str::to_string) {
                spawn_update_dns_task(app, name);
            }
        }
        KeyCode::Char('L') => match app.selected_endpoint() {
            EndpointSelection::Remote(ep) => spawn_remote_logs_viewer(app, ep),
            EndpointSelection::Local => {
                app.focus = FocusPanel::Logs;
                app.log_follow = true;
                app.log_scroll = 0;
            }
        },
        KeyCode::Char(':') => {
            app.modal = Some(ModalKind::CommandPalette {
                query: String::new(),
                selected: 0,
            });
        }
        KeyCode::Char('p') if modifiers.contains(KeyModifiers::CONTROL) => {
            app.modal = Some(ModalKind::CommandPalette {
                query: String::new(),
                selected: 0,
            });
        }
        KeyCode::Char('e') => {
            if let Some(view) = app.selected_profile() {
                app.modal = Some(build_editor_modal(&view.name, &view.config));
            }
        }
        KeyCode::Char('E') => open_remote_admin_editor(app),
        KeyCode::Char('I') => open_service_wizard(app),
        KeyCode::Char('n') => {
            app.modal = Some(build_new_profile_wizard());
        }
        KeyCode::Char('l') => {
            if modifiers.contains(KeyModifiers::CONTROL) {
                let total = app.file_logs.len() + app.app_logs.len();
                app.logs_cleared_at = total;
                app.log_follow = true;
                app.log_scroll = 0;
            } else {
                app.log_filter = app.log_filter.next();
                app.log_follow = true;
                app.log_scroll = 0;
            }
        }
        KeyCode::Char('/') => {
            app.focus = FocusPanel::Logs;
            app.log_follow = true;
            app.searching_logs = true;
        }
        KeyCode::Char('?') => app.modal = Some(ModalKind::Help),
        _ => {}
    }

    false
}

fn handle_modal_key(app: &mut AppState, key: KeyEvent) -> bool {
    let code = key.code;
    let Some(modal) = app.modal.take() else {
        return false;
    };

    match modal {
        ModalKind::ConfirmDestroy {
            profile,
            instance_id,
            remote_endpoint,
            step,
        } => match code {
            KeyCode::Enter | KeyCode::Char('y') | KeyCode::Char('s') => {
                if let Some(ep) = remote_endpoint {
                    if step == 1 {
                        app.modal = Some(ModalKind::ConfirmDestroy {
                            profile,
                            instance_id,
                            remote_endpoint: Some(ep),
                            step: 2,
                        });
                    } else {
                        spawn_remote_op(
                            app,
                            ep,
                            "destroy_cloud",
                            serde_json::json!({"profile": profile}),
                        );
                    }
                } else {
                    spawn_destroy_task(app, profile);
                }
            }
            KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('q') => {}
            other_code => {
                let _ = other_code;
                app.modal = Some(ModalKind::ConfirmDestroy {
                    profile,
                    instance_id,
                    remote_endpoint,
                    step,
                });
            }
        },
        ModalKind::ConfirmCreate { profile, exists } => match code {
            KeyCode::Enter | KeyCode::Char('y') | KeyCode::Char('s') => {
                spawn_create_task(app, profile, exists);
            }
            KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('q') => {}
            _ => app.modal = Some(ModalKind::ConfirmCreate { profile, exists }),
        },
        ModalKind::ConfirmPanic {
            active_tunnels,
            ephemeral_clouds,
        } => match code {
            KeyCode::Enter | KeyCode::Char('y') | KeyCode::Char('s') => {
                spawn_panic_task(app);
            }
            KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('q') => {}
            _ => {
                app.modal = Some(ModalKind::ConfirmPanic {
                    active_tunnels,
                    ephemeral_clouds,
                });
            }
        },
        ModalKind::ConfirmQuit { active_count } => match code {
            KeyCode::Enter | KeyCode::Char('y') | KeyCode::Char('q') => return true,
            KeyCode::Esc | KeyCode::Char('n') => {}
            _ => app.modal = Some(ModalKind::ConfirmQuit { active_count }),
        },
        ModalKind::ReportViewer {
            title,
            profile_name,
            lines,
            mut scroll,
        } => match code {
            KeyCode::Esc | KeyCode::Char('q') | KeyCode::Enter => {}
            KeyCode::Down | KeyCode::Char('j') => {
                scroll = scroll.saturating_add(1).min(lines.len().saturating_sub(1));
                app.modal = Some(ModalKind::ReportViewer {
                    title,
                    profile_name,
                    lines,
                    scroll,
                });
            }
            KeyCode::Up | KeyCode::Char('k') => {
                scroll = scroll.saturating_sub(1);
                app.modal = Some(ModalKind::ReportViewer {
                    title,
                    profile_name,
                    lines,
                    scroll,
                });
            }
            KeyCode::Char('c') | KeyCode::Char('y') => {
                let text = lines.join("\n");
                let copied = copy_to_clipboard(&text);
                let msg = if copied {
                    "Contenido copiado al portapapeles."
                } else {
                    "No se encontró utilidad de portapapeles (wl-copy/xclip/xsel/clip)."
                };
                app.set_toast(msg, if copied { Color::Green } else { Color::Yellow });
                app.push_app_log(msg);
                app.modal = Some(ModalKind::ReportViewer {
                    title,
                    profile_name,
                    lines,
                    scroll,
                });
            }
            KeyCode::Char('w') => {
                if let Some(pname) = profile_name.as_deref()
                    && let Some(view) = app.profiles.iter().find(|v| v.name == pname)
                {
                    let rep = build_report(
                        &view.name,
                        &view.config,
                        &view.runtime,
                        view.cloud.as_ref(),
                        None,
                        None,
                    );
                    let md_path = PathBuf::from(format!("report-{pname}.md"));
                    let json_path = PathBuf::from(format!("report-{pname}.json"));
                    match write_reports(&rep, Some(&md_path), Some(&json_path)) {
                        Ok(()) => {
                            let msg = format!(
                                "Reporte guardado: {} y {}",
                                md_path.display(),
                                json_path.display()
                            );
                            app.set_toast(msg.clone(), Color::Green);
                            app.push_app_log(msg);
                        }
                        Err(e) => {
                            let msg = format!("Error guardando reporte: {e}");
                            app.set_toast(msg.clone(), Color::Red);
                            app.push_app_log(msg);
                        }
                    }
                } else {
                    app.set_toast("Solo disponible para reportes de perfil.", Color::Yellow);
                }
                app.modal = Some(ModalKind::ReportViewer {
                    title,
                    profile_name,
                    lines,
                    scroll,
                });
            }
            _ => {
                app.modal = Some(ModalKind::ReportViewer {
                    title,
                    profile_name,
                    lines,
                    scroll,
                });
            }
        },
        ModalKind::DoctorResult {
            title,
            lines,
            mut scroll,
        } => match code {
            KeyCode::Esc | KeyCode::Char('q') | KeyCode::Enter => {}
            KeyCode::Down | KeyCode::Char('j') => {
                scroll = scroll.saturating_add(1).min(lines.len().saturating_sub(1));
                app.modal = Some(ModalKind::DoctorResult {
                    title,
                    lines,
                    scroll,
                });
            }
            KeyCode::Up | KeyCode::Char('k') => {
                scroll = scroll.saturating_sub(1);
                app.modal = Some(ModalKind::DoctorResult {
                    title,
                    lines,
                    scroll,
                });
            }
            _ => {
                app.modal = Some(ModalKind::DoctorResult {
                    title,
                    lines,
                    scroll,
                });
            }
        },
        ModalKind::DiagViewer {
            title,
            snapshot,
            remote_endpoint,
            mut active_tab,
            mut scroll,
        } => match code {
            KeyCode::Esc | KeyCode::Char('q') => {}
            KeyCode::Char('1') => {
                active_tab = 0;
                scroll = 0;
                app.modal = Some(ModalKind::DiagViewer {
                    title,
                    snapshot,
                    remote_endpoint,
                    active_tab,
                    scroll,
                });
            }
            KeyCode::Char('2') => {
                active_tab = 1;
                scroll = 0;
                app.modal = Some(ModalKind::DiagViewer {
                    title,
                    snapshot,
                    remote_endpoint,
                    active_tab,
                    scroll,
                });
            }
            KeyCode::Char('3') => {
                active_tab = 2;
                scroll = 0;
                app.modal = Some(ModalKind::DiagViewer {
                    title,
                    snapshot,
                    remote_endpoint,
                    active_tab,
                    scroll,
                });
            }
            KeyCode::Char('4') => {
                active_tab = 3;
                scroll = 0;
                app.modal = Some(ModalKind::DiagViewer {
                    title,
                    snapshot,
                    remote_endpoint,
                    active_tab,
                    scroll,
                });
            }
            KeyCode::Right | KeyCode::Tab => {
                active_tab = (active_tab + 1) % 4;
                scroll = 0;
                app.modal = Some(ModalKind::DiagViewer {
                    title,
                    snapshot,
                    remote_endpoint,
                    active_tab,
                    scroll,
                });
            }
            KeyCode::Left | KeyCode::BackTab => {
                active_tab = if active_tab == 0 { 3 } else { active_tab - 1 };
                scroll = 0;
                app.modal = Some(ModalKind::DiagViewer {
                    title,
                    snapshot,
                    remote_endpoint,
                    active_tab,
                    scroll,
                });
            }
            KeyCode::Down | KeyCode::Char('j') => {
                let max_idx = build_diag_tab_lines(&snapshot, active_tab)
                    .len()
                    .saturating_sub(1);
                scroll = scroll.saturating_add(1).min(max_idx);
                app.modal = Some(ModalKind::DiagViewer {
                    title,
                    snapshot,
                    remote_endpoint,
                    active_tab,
                    scroll,
                });
            }
            KeyCode::PageDown => {
                let max_idx = build_diag_tab_lines(&snapshot, active_tab)
                    .len()
                    .saturating_sub(1);
                scroll = scroll.saturating_add(10).min(max_idx);
                app.modal = Some(ModalKind::DiagViewer {
                    title,
                    snapshot,
                    remote_endpoint,
                    active_tab,
                    scroll,
                });
            }
            KeyCode::Up | KeyCode::Char('k') => {
                scroll = scroll.saturating_sub(1);
                app.modal = Some(ModalKind::DiagViewer {
                    title,
                    snapshot,
                    remote_endpoint,
                    active_tab,
                    scroll,
                });
            }
            KeyCode::PageUp => {
                scroll = scroll.saturating_sub(10);
                app.modal = Some(ModalKind::DiagViewer {
                    title,
                    snapshot,
                    remote_endpoint,
                    active_tab,
                    scroll,
                });
            }
            KeyCode::Char('y') | KeyCode::Char('c') => {
                let text: String = build_diag_tab_lines(&snapshot, active_tab)
                    .into_iter()
                    .map(|(l, _)| l)
                    .collect::<Vec<_>>()
                    .join("\n");
                let copied = copy_to_clipboard(&text);
                app.set_toast(
                    if copied {
                        "Pestaña diag copiada al portapapeles."
                    } else {
                        "No se encontró utilidad de portapapeles."
                    },
                    if copied { Color::Green } else { Color::Yellow },
                );
                app.modal = Some(ModalKind::DiagViewer {
                    title,
                    snapshot,
                    remote_endpoint,
                    active_tab,
                    scroll,
                });
            }
            KeyCode::Char('e') => {
                if let Some(ep) = remote_endpoint {
                    spawn_remote_diag_pull_task(app, ep, Some(snapshot.profile));
                } else {
                    let out = PathBuf::from(format!("diag-{}.tar.gz", snapshot.profile));
                    match export_diag_bundle(Some(&snapshot.profile), &out) {
                        Ok(res) => {
                            let short = &res.sha256[..12.min(res.sha256.len())];
                            let msg = format!(
                                "Paquete diag exportado: {} (SHA-256: {short}...)",
                                res.out_path
                            );
                            app.set_toast(msg.clone(), Color::Green);
                            app.push_app_log(msg);
                        }
                        Err(e) => {
                            app.set_toast(format!("Error exportando diag: {e}"), Color::Red);
                        }
                    }
                    app.modal = Some(ModalKind::DiagViewer {
                        title,
                        snapshot,
                        remote_endpoint,
                        active_tab,
                        scroll,
                    });
                }
            }
            _ => {
                app.modal = Some(ModalKind::DiagViewer {
                    title,
                    snapshot,
                    remote_endpoint,
                    active_tab,
                    scroll,
                });
            }
        },
        ModalKind::CommandPalette {
            mut query,
            mut selected,
        } => match code {
            KeyCode::Esc => {}
            KeyCode::Down => {
                let len = filter_palette_commands(&query).len();
                if len > 0 {
                    selected = (selected + 1) % len;
                }
                app.modal = Some(ModalKind::CommandPalette { query, selected });
            }
            KeyCode::Up => {
                let len = filter_palette_commands(&query).len();
                if len > 0 {
                    selected = if selected == 0 { len - 1 } else { selected - 1 };
                }
                app.modal = Some(ModalKind::CommandPalette { query, selected });
            }
            KeyCode::End | KeyCode::Char('G') if app.focus == FocusPanel::Logs => {
            let total = app.visible_logs().len();
            let vh = app.log_viewport_height.max(1);
            app.log_follow = true;
            app.log_scroll = total.saturating_sub(vh);
        }
        KeyCode::Enter => {
                let filtered = filter_palette_commands(&query);
                if let Some(cmd) = filtered.get(selected).copied() {
                    execute_palette_command(app, cmd.id);
                }
            }
            KeyCode::Backspace => {
                query.pop();
                selected = 0;
                app.modal = Some(ModalKind::CommandPalette { query, selected });
            }
            KeyCode::Char(ch) => {
                query.push(ch);
                selected = 0;
                app.modal = Some(ModalKind::CommandPalette { query, selected });
            }
            _ => {
                app.modal = Some(ModalKind::CommandPalette { query, selected });
            }
        },
        ModalKind::ConfirmClean { profile } => match code {
            KeyCode::Enter | KeyCode::Char('y') | KeyCode::Char('s') => {
                match clean_local_state(Some(&profile), false) {
                    Ok(removed) => {
                        let msg = format!(
                            "Limpieza local de '{profile}': {} archivo(s) eliminados (cloud intacto).",
                            removed.len()
                        );
                        app.set_toast(msg.clone(), Color::Green);
                        app.push_app_log(msg);
                        app.refresh_data();
                    }
                    Err(e) => {
                        app.modal = Some(ModalKind::Error {
                            title: "Error limpiando estado".to_string(),
                            body: sanitize_text(&e.to_string()),
                        });
                    }
                }
            }
            KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('q') => {}
            _ => app.modal = Some(ModalKind::ConfirmClean { profile }),
        },
        ModalKind::ConfirmReap { prefix } => match code {
            KeyCode::Enter | KeyCode::Char('y') | KeyCode::Char('s') => {
                spawn_reap_task(app, prefix);
            }
            KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('q') => {}
            _ => app.modal = Some(ModalKind::ConfirmReap { prefix }),
        },
        ModalKind::ConfirmRemoteAdmin {
            endpoint,
            method,
            params,
            summary,
        } => match code {
            KeyCode::Enter | KeyCode::Char('y') | KeyCode::Char('s') => {
                spawn_remote_op(app, endpoint, method, params);
            }
            KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('q') => {}
            _ => {
                app.modal = Some(ModalKind::ConfirmRemoteAdmin {
                    endpoint,
                    method,
                    params,
                    summary,
                });
            }
        },
        ModalKind::ConfirmRemoteAdminBatch(batch) => match code {
            KeyCode::Enter | KeyCode::Char('y') | KeyCode::Char('s') => {
                spawn_remote_admin_batch(app, batch);
            }
            KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('q') => {}
            _ => app.modal = Some(ModalKind::ConfirmRemoteAdminBatch(batch)),
        },
        ModalKind::RemoteAdminEditor {
            endpoint,
            mut field_idx,
            mut fields,
            mut validation_err,
        } => match code {
            KeyCode::Esc => {}
            KeyCode::Tab | KeyCode::Down => {
                field_idx = (field_idx + 1) % fields.len();
                app.modal = Some(ModalKind::RemoteAdminEditor {
                    endpoint,
                    field_idx,
                    fields,
                    validation_err,
                });
            }
            KeyCode::BackTab | KeyCode::Up => {
                field_idx = if field_idx == 0 {
                    fields.len() - 1
                } else {
                    field_idx - 1
                };
                app.modal = Some(ModalKind::RemoteAdminEditor {
                    endpoint,
                    field_idx,
                    fields,
                    validation_err,
                });
            }
            KeyCode::Enter => match prepare_remote_admin_batch(&endpoint, &fields) {
                Ok(batch) => {
                    app.modal = Some(ModalKind::ConfirmRemoteAdminBatch(batch));
                }
                Err(e) => {
                    validation_err = Some(sanitize_text(&e.to_string()));
                    app.modal = Some(ModalKind::RemoteAdminEditor {
                        endpoint,
                        field_idx,
                        fields,
                        validation_err,
                    });
                }
            },
            _ => {
                if let Some((_, textarea)) = fields.get_mut(field_idx) {
                    textarea.input(key);
                }
                app.modal = Some(ModalKind::RemoteAdminEditor {
                    endpoint,
                    field_idx,
                    fields,
                    validation_err: None,
                });
            }
        },
        ModalKind::ServiceWizard {
            remote_endpoint,
            profile,
            mut kind,
            mut system_scope,
            mut preview_lines,
            mut scroll,
        } => match code {
            KeyCode::Esc | KeyCode::Char('q') => {}
            KeyCode::Char('t') => {
                kind = match kind {
                    ServiceKind::Tunnel => ServiceKind::Agent,
                    ServiceKind::Agent => ServiceKind::Watchdog,
                    ServiceKind::Watchdog => ServiceKind::Tunnel,
                };
                preview_lines = render_service_preview(
                    &app.cfg,
                    &app.config_path,
                    &profile,
                    kind,
                    system_scope,
                );
                scroll = 0;
                app.modal = Some(ModalKind::ServiceWizard {
                    remote_endpoint,
                    profile,
                    kind,
                    system_scope,
                    preview_lines,
                    scroll,
                });
            }
            KeyCode::Char('m') => {
                system_scope = !system_scope;
                preview_lines = render_service_preview(
                    &app.cfg,
                    &app.config_path,
                    &profile,
                    kind,
                    system_scope,
                );
                scroll = 0;
                app.modal = Some(ModalKind::ServiceWizard {
                    remote_endpoint,
                    profile,
                    kind,
                    system_scope,
                    preview_lines,
                    scroll,
                });
            }
            KeyCode::Down | KeyCode::Char('j') => {
                scroll = scroll
                    .saturating_add(1)
                    .min(preview_lines.len().saturating_sub(1));
                app.modal = Some(ModalKind::ServiceWizard {
                    remote_endpoint,
                    profile,
                    kind,
                    system_scope,
                    preview_lines,
                    scroll,
                });
            }
            KeyCode::Up | KeyCode::Char('k') => {
                scroll = scroll.saturating_sub(1);
                app.modal = Some(ModalKind::ServiceWizard {
                    remote_endpoint,
                    profile,
                    kind,
                    system_scope,
                    preview_lines,
                    scroll,
                });
            }
            KeyCode::Char('i') | KeyCode::Enter => {
                if let Some(ep) = remote_endpoint {
                    let is_agent = kind == ServiceKind::Agent;
                    let role = if is_agent { "agent" } else { &profile };
                    let scope_lbl = if system_scope { "system" } else { "user" };
                    app.modal = Some(ModalKind::ConfirmRemoteAdmin {
                        endpoint: ep.clone(),
                        method: "install_service",
                        params: serde_json::json!({
                            "profile": profile,
                            "agent": is_agent,
                            "system": system_scope,
                            "confirmed": true
                        }),
                        summary: format!(
                            "Se instalará el servicio '{role}' ({scope_lbl}) en el endpoint remoto '{ep}'.\nRequiere allow_remote_admin = true."
                        ),
                    });
                } else {
                    spawn_local_service_op(app, profile, kind, system_scope, true);
                }
            }
            KeyCode::Char('u') => {
                if let Some(ep) = remote_endpoint {
                    let is_agent = kind == ServiceKind::Agent;
                    let role = if is_agent { "agent" } else { &profile };
                    let scope_lbl = if system_scope { "system" } else { "user" };
                    app.modal = Some(ModalKind::ConfirmRemoteAdmin {
                        endpoint: ep.clone(),
                        method: "uninstall_service",
                        params: serde_json::json!({
                            "profile": profile,
                            "agent": is_agent,
                            "system": system_scope,
                            "confirmed": true
                        }),
                        summary: format!(
                            "Se desinstalará el servicio '{role}' ({scope_lbl}) del endpoint remoto '{ep}'.\nRequiere allow_remote_admin = true."
                        ),
                    });
                } else {
                    spawn_local_service_op(app, profile, kind, system_scope, false);
                }
            }
            _ => {
                app.modal = Some(ModalKind::ServiceWizard {
                    remote_endpoint,
                    profile,
                    kind,
                    system_scope,
                    preview_lines,
                    scroll,
                });
            }
        },
        ModalKind::ProfileEditor {
            profile_name,
            mut field_idx,
            mut fields,
            mut validation_err,
        } => match code {
            KeyCode::Esc => {}
            KeyCode::Tab | KeyCode::Down => {
                field_idx = (field_idx + 1) % fields.len();
                app.modal = Some(ModalKind::ProfileEditor {
                    profile_name,
                    field_idx,
                    fields,
                    validation_err,
                });
            }
            KeyCode::BackTab | KeyCode::Up => {
                field_idx = if field_idx == 0 {
                    fields.len() - 1
                } else {
                    field_idx - 1
                };
                app.modal = Some(ModalKind::ProfileEditor {
                    profile_name,
                    field_idx,
                    fields,
                    validation_err,
                });
            }
            KeyCode::End | KeyCode::Char('G') if app.focus == FocusPanel::Logs => {
            let total = app.visible_logs().len();
            let vh = app.log_viewport_height.max(1);
            app.log_follow = true;
            app.log_scroll = total.saturating_sub(vh);
        }
        KeyCode::Enter => {
                match apply_editor_and_save(app, &profile_name, &fields) {
                    Ok(()) => {
                        app.refresh_data();
                        app.push_app_log(format!(
                            "Perfil '{profile_name}' guardado en {}.",
                            app.config_path.display()
                        ));
                    }
                    Err(e) => {
                        validation_err = Some(sanitize_text(&e.to_string()));
                        app.modal = Some(ModalKind::ProfileEditor {
                            profile_name,
                            field_idx,
                            fields,
                            validation_err,
                        });
                    }
                }
            }
            _ => {
                if let Some((_, textarea)) = fields.get_mut(field_idx) {
                    textarea.input(key);
                }
                app.modal = Some(ModalKind::ProfileEditor {
                    profile_name,
                    field_idx,
                    fields,
                    validation_err: None,
                });
            }
        },
        ModalKind::NewProfileWizard {
            mut field_idx,
            mut fields,
            mut validation_err,
        } => match code {
            KeyCode::Esc => {}
            KeyCode::Tab | KeyCode::Down => {
                field_idx = (field_idx + 1) % fields.len();
                app.modal = Some(ModalKind::NewProfileWizard {
                    field_idx,
                    fields,
                    validation_err,
                });
            }
            KeyCode::BackTab | KeyCode::Up => {
                field_idx = if field_idx == 0 {
                    fields.len() - 1
                } else {
                    field_idx - 1
                };
                app.modal = Some(ModalKind::NewProfileWizard {
                    field_idx,
                    fields,
                    validation_err,
                });
            }
            KeyCode::Enter => match apply_new_profile_wizard_and_save(app, &fields) {
                Ok(created_name) => {
                    app.refresh_data();
                    if let Some(idx) = app.profiles.iter().position(|p| p.name == created_name) {
                        app.list_state.select(Some(idx));
                    }
                    app.push_app_log(format!(
                        "Perfil '{created_name}' creado y guardado en {}.",
                        app.config_path.display()
                    ));
                }
                Err(e) => {
                    validation_err = Some(sanitize_text(&e.to_string()));
                    app.modal = Some(ModalKind::NewProfileWizard {
                        field_idx,
                        fields,
                        validation_err,
                    });
                }
            },
            _ => {
                if let Some((_, textarea)) = fields.get_mut(field_idx) {
                    textarea.input(key);
                }
                app.modal = Some(ModalKind::NewProfileWizard {
                    field_idx,
                    fields,
                    validation_err: None,
                });
            }
        },
        m @ (ModalKind::Help | ModalKind::Error { .. } | ModalKind::ProfileDetail { .. }) => {
            if !matches!(
                code,
                KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q') | KeyCode::Char('?')
            ) {
                app.modal = Some(m);
            }
        }
    }

    false
}

fn build_editor_modal(name: &str, prof: &crate::config::ProfileConfig) -> ModalKind {
    let ports_str = prof
        .effective_tunnel_ports()
        .iter()
        .map(u16::to_string)
        .collect::<Vec<_>>()
        .join(",");
    let max_cost_str = prof
        .max_cost_usd
        .map(|v| format!("{v:.2}"))
        .unwrap_or_default();

    let raw_fields = [
        ("ssh_host", prof.ssh_host.clone()),
        ("ssh_port", prof.ssh_port.to_string()),
        ("tunnel_ports (csv)", ports_str),
        ("ssh_user", prof.ssh_user.clone()),
        ("local_bind", prof.local_bind.clone()),
        ("remote_bind", prof.remote_bind.clone()),
        ("health_url", prof.health_url.clone().unwrap_or_default()),
        ("cloud_ttl_hours", prof.cloud_ttl_hours.to_string()),
        ("max_cost_usd", max_cost_str),
    ];

    let fields = raw_fields
        .into_iter()
        .map(|(label, val)| {
            let mut ta = TextArea::new(vec![val]);
            ta.move_cursor(ratatui_textarea::CursorMove::End);
            (label, ta)
        })
        .collect();

    ModalKind::ProfileEditor {
        profile_name: name.to_string(),
        field_idx: 0,
        fields,
        validation_err: None,
    }
}

fn apply_editor_and_save(
    app: &mut AppState,
    profile_name: &str,
    fields: &[(&'static str, TextArea<'static>)],
) -> Result<()> {
    let get = |idx: usize| -> String {
        fields
            .get(idx)
            .map(|(_, ta)| ta.lines().join("").trim().to_string())
            .unwrap_or_default()
    };

    let mut next_cfg = app.cfg.clone();
    let prof = next_cfg
        .profiles
        .get_mut(profile_name)
        .ok_or_else(|| anyhow::anyhow!("Perfil '{profile_name}' no encontrado"))?;

    prof.ssh_host = get(0);
    prof.ssh_port = get(1)
        .parse::<u16>()
        .map_err(|_| anyhow::anyhow!("ssh_port inválido"))?;
    let ports_raw = get(2);
    if ports_raw.is_empty() {
        prof.tunnel_ports.clear();
    } else {
        let mut parsed_ports = Vec::new();
        for tok in ports_raw.split(',') {
            let p = tok
                .trim()
                .parse::<u16>()
                .map_err(|_| anyhow::anyhow!("Puerto inválido en tunnel_ports: '{tok}'"))?;
            parsed_ports.push(p);
        }
        prof.tunnel_ports = parsed_ports;
    }
    prof.ssh_user = get(3);
    prof.local_bind = get(4);
    prof.remote_bind = get(5);
    let hu = get(6);
    prof.health_url = if hu.is_empty() { None } else { Some(hu) };
    prof.cloud_ttl_hours = get(7)
        .parse::<u64>()
        .map_err(|_| anyhow::anyhow!("cloud_ttl_hours inválido"))?;
    let mc = get(8);
    prof.max_cost_usd = if mc.is_empty() {
        None
    } else {
        Some(
            mc.parse::<f64>()
                .map_err(|_| anyhow::anyhow!("max_cost_usd inválido"))?,
        )
    };

    next_cfg.save(&app.config_path)?;
    app.cfg = next_cfg;
    Ok(())
}

fn build_new_profile_wizard() -> ModalKind {
    let raw_fields = [
        ("nombre_perfil", "nuevo-perfil"),
        ("mode (local/reverse)", "local"),
        ("ssh_host", "203.0.113.10"),
        ("ssh_port", "22"),
        ("ssh_user", "audit"),
        ("identity_file", "~/.ssh/id_ed25519"),
        ("local_bind", "127.0.0.1:8080"),
        ("remote_bind", "127.0.0.1:9000"),
        ("health_url", "http://127.0.0.1:8080/"),
        ("cloud_ttl_hours", "0"),
    ];

    let fields = raw_fields
        .into_iter()
        .map(|(label, val)| {
            let mut ta = TextArea::new(vec![val.to_string()]);
            ta.move_cursor(ratatui_textarea::CursorMove::End);
            (label, ta)
        })
        .collect();

    ModalKind::NewProfileWizard {
        field_idx: 0,
        fields,
        validation_err: None,
    }
}

fn apply_new_profile_wizard_and_save(
    app: &mut AppState,
    fields: &[(&'static str, TextArea<'static>)],
) -> Result<String> {
    let get = |idx: usize| -> String {
        fields
            .get(idx)
            .map(|(_, ta)| ta.lines().join("").trim().to_string())
            .unwrap_or_default()
    };

    let profile_name = get(0);
    if profile_name.is_empty() {
        anyhow::bail!("nombre_perfil no puede estar vacío");
    }
    if app.cfg.profiles.contains_key(&profile_name) {
        anyhow::bail!("Ya existe el perfil '{profile_name}'");
    }

    let mode = match get(1).to_ascii_lowercase().as_str() {
        "local" => TunnelMode::Local,
        "reverse" => TunnelMode::Reverse,
        other => anyhow::bail!("mode inválido '{other}': usa 'local' o 'reverse'"),
    };
    let ssh_host = get(2);
    let ssh_port = get(3)
        .parse::<u16>()
        .map_err(|_| anyhow::anyhow!("ssh_port inválido"))?;
    let ssh_user = get(4);
    let id_raw = get(5);
    let identity_file = if id_raw.is_empty() { None } else { Some(id_raw) };
    let local_bind = get(6);
    let remote_bind = get(7);
    let hu = get(8);
    let health_url = if hu.is_empty() { None } else { Some(hu) };
    let cloud_ttl_hours = get(9)
        .parse::<u64>()
        .map_err(|_| anyhow::anyhow!("cloud_ttl_hours inválido"))?;

    let mut next_cfg = app.cfg.clone();
    next_cfg.profiles.insert(
        profile_name.clone(),
        ProfileConfig {
            mode,
            ssh_host,
            ssh_port,
            tunnel_port: None,
            tunnel_ports: Vec::new(),
            ssh_user,
            identity_file,
            local_bind,
            remote_bind,
            health_url,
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
    next_cfg.validate()?;
    next_cfg.save(&app.config_path)?;
    app.cfg = next_cfg;
    Ok(profile_name)
}

fn copy_to_clipboard(text: &str) -> bool {
    #[cfg(target_os = "windows")]
    let candidates: &[(&str, &[&str])] = &[("clip", &[])];
    #[cfg(not(target_os = "windows"))]
    let candidates: &[(&str, &[&str])] = &[
        ("wl-copy", &[]),
        ("xclip", &["-selection", "clipboard"]),
        ("xsel", &["--clipboard", "--input"]),
    ];

    for (bin, args) in candidates {
        if let Ok(mut child) = std::process::Command::new(bin)
            .args(*args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            if let Some(mut stdin) = child.stdin.take() {
                let _ = stdin.write_all(text.as_bytes());
            }
            if let Ok(st) = child.wait()
                && st.success()
            {
                return true;
            }
        }
    }
    false
}

fn spawn_remote_poll(app: &mut AppState) {
    if app.remote_poll_inflight
        || (app.cfg.endpoints.is_empty() && app.cfg.remote_endpoints.is_empty())
    {
        return;
    }
    app.remote_poll_inflight = true;
    let cfg = app.cfg.clone();
    let tx = app.tx.clone();
    let profile_hint = app.selected_profile_name().map(str::to_string);

    tokio::spawn(async move {
        let mut results = BTreeMap::new();
        for ep in list_configured_endpoints(&cfg) {
            let Ok(target) = resolve_remote_target(&cfg, Some(&ep.name), profile_hint.as_deref())
            else {
                continue;
            };
            let entry = match call_remote_rpc(&target, "status", serde_json::json!({})).await {
                Ok(val) => parse_remote_status(&val),
                Err(_) => RemoteEndpointStatus {
                    connected: false,
                    state_label: "DESCONECTADO".to_string(),
                    pid: None,
                    uptime: "-".to_string(),
                    http_status: "-".to_string(),
                },
            };
            results.insert(ep.name, entry);
        }
        let _ = tx.send(TuiEvent::RemotePolled(results));
    });
}

fn parse_remote_status(val: &Value) -> RemoteEndpointStatus {
    let first = val
        .get("profiles")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first());
    let runtime = first.and_then(|item| item.get("runtime"));

    let state_label = runtime
        .and_then(|r| r.get("state"))
        .and_then(Value::as_str)
        .unwrap_or("unknown")
        .to_string();
    let pid = runtime
        .and_then(|r| r.get("tunnel_pid").or_else(|| r.get("supervisor_pid")))
        .and_then(Value::as_u64)
        .map(|p| p as u32);
    let http_status = runtime
        .and_then(|r| r.get("last_health"))
        .and_then(|h| h.get("http_status"))
        .and_then(Value::as_u64)
        .map(|c| c.to_string())
        .unwrap_or_else(|| "-".to_string());
    let uptime = runtime
        .and_then(|r| r.get("started_at"))
        .and_then(Value::as_str)
        .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
        .map(|dt| {
            let secs = Utc::now()
                .signed_duration_since(dt.with_timezone(&Utc))
                .num_seconds()
                .max(0) as u64;
            format_duration(secs)
        })
        .unwrap_or_else(|| "-".to_string());

    RemoteEndpointStatus {
        connected: true,
        state_label,
        pid,
        uptime,
        http_status,
    }
}

fn spawn_remote_op(app: &mut AppState, endpoint_name: String, method: &'static str, params: Value) {
    if app.busy_label.is_some() {
        return;
    }
    let profile_hint = app.selected_profile_name().map(str::to_string);
    let target = match resolve_remote_target(&app.cfg, Some(&endpoint_name), profile_hint.as_deref()) {
        Ok(t) => t,
        Err(e) => {
            app.modal = Some(ModalKind::Error {
                title: "Endpoint inválido".to_string(),
                body: sanitize_text(&e.to_string()),
            });
            return;
        }
    };
    app.busy_label = Some(format!("RPC '{method}' -> {endpoint_name}..."));
    let tx = app.tx.clone();
    tokio::spawn(async move {
        match call_remote_rpc(&target, method, params).await {
            Ok(res) => {
                let _ = tx.send(TuiEvent::OpFinished {
                    ok_msg: Some(format!(
                        "Remoto '{endpoint_name}' ({method}): {}",
                        sanitize_text(&res.to_string())
                    )),
                    err_msg: None,
                    refresh: true,
                });
            }
            Err(e) => {
                let _ = tx.send(TuiEvent::OpFinished {
                    ok_msg: None,
                    err_msg: Some(format!("{e:#}")),
                    refresh: true,
                });
            }
        }
    });
}

fn spawn_panic_task(app: &mut AppState) {
    if app.busy_label.is_some() {
        return;
    }
    app.busy_label = Some("PANICO: deteniendo túneles y destruyendo efímeros...".to_string());
    let cfg = app.cfg.clone();
    let tx = app.tx.clone();

    tokio::spawn(async move {
        let mut stopped = 0usize;
        let mut destroyed = 0usize;
        let mut errs = Vec::new();

        for name in cfg.profiles.keys() {
            if let Ok(true) = stop_profile_tunnel(name) {
                stopped += 1;
            }
        }

        if let Some(cloud_cfg) = &cfg.cloud {
            match build_vultr_provider(cloud_cfg) {
                Ok(provider) => {
                    let store = CloudStateStore::default_store();
                    for (name, prof) in &cfg.profiles {
                        if prof.is_ephemeral() && store.load_state(name).is_some() {
                            match cloud_destroy_with_provider(&provider, name, true, None).await {
                                Ok(()) => destroyed += 1,
                                Err(e) => errs.push(format!("{name}: {e}")),
                            }
                        }
                    }
                }
                Err(e) => errs.push(format!("Proveedor cloud: {e}")),
            }
        }

        let _ = tx.send(TuiEvent::OpFinished {
            ok_msg: Some(format!(
                "Botón de pánico ejecutado: túneles detenidos={stopped}, instancias efímeras destruidas={destroyed}."
            )),
            err_msg: if errs.is_empty() {
                None
            } else {
                Some(errs.join(" | "))
            },
            refresh: true,
        });
    });
}

fn spawn_start_tunnel_task(app: &mut AppState, profile: String) {
    if app.busy_label.is_some() {
        return;
    }
    app.busy_label = Some(format!("Iniciando túnel '{profile}'..."));
    let cfg_path = app.config_path.clone();
    let tx = app.tx.clone();
    tokio::spawn(async move {
        let res = tokio::task::spawn_blocking(move || spawn_detached_supervisor(&cfg_path, &profile))
            .await;
        match res {
            Ok(Ok(pid)) => {
                let _ = tx.send(TuiEvent::OpFinished {
                    ok_msg: Some(format!("Supervisor de túnel iniciado (PID {pid}).")),
                    err_msg: None,
                    refresh: true,
                });
            }
            Ok(Err(e)) => {
                let _ = tx.send(TuiEvent::OpFinished {
                    ok_msg: None,
                    err_msg: Some(format!("{e:#}")),
                    refresh: true,
                });
            }
            Err(e) => {
                let _ = tx.send(TuiEvent::OpFinished {
                    ok_msg: None,
                    err_msg: Some(format!("Error interno lanzando supervisor: {e}")),
                    refresh: true,
                });
            }
        }
    });
}

fn spawn_stop_tunnel_task(app: &mut AppState, profile: String) {
    if app.busy_label.is_some() {
        return;
    }
    app.busy_label = Some(format!("Deteniendo túnel '{profile}'..."));
    let tx = app.tx.clone();
    tokio::spawn(async move {
        let res = tokio::task::spawn_blocking(move || stop_profile_tunnel(&profile)).await;
        match res {
            Ok(Ok(stopped)) => {
                let msg = if stopped {
                    "Túnel detenido correctamente."
                } else {
                    "El túnel ya se encontraba detenido."
                };
                let _ = tx.send(TuiEvent::OpFinished {
                    ok_msg: Some(msg.to_string()),
                    err_msg: None,
                    refresh: true,
                });
            }
            Ok(Err(e)) => {
                let _ = tx.send(TuiEvent::OpFinished {
                    ok_msg: None,
                    err_msg: Some(format!("{e:#}")),
                    refresh: true,
                });
            }
            Err(e) => {
                let _ = tx.send(TuiEvent::OpFinished {
                    ok_msg: None,
                    err_msg: Some(format!("Error interno deteniendo túnel: {e}")),
                    refresh: true,
                });
            }
        }
    });
}

fn spawn_health_task(app: &mut AppState, profile: String, url: String) {
    if app.busy_label.is_some() {
        return;
    }
    app.busy_label = Some(format!("Ejecutando health check en '{profile}'..."));
    let tx = app.tx.clone();
    tokio::spawn(async move {
        let res = check_health(&url, Duration::from_secs(8)).await;
        let store = StateStore::default_store();
        if let Some(mut st) = store.load_state(&profile) {
            st.push_latency(res.latency_ms);
            st.last_health = Some(res.clone());
            st.updated_at = Utc::now();
            let _ = store.save_state(&st);
        }
        let summary = if res.reachable {
            format!(
                "Health '{profile}': HTTP {} ({} ms)",
                res.http_status.unwrap_or(0),
                res.latency_ms
            )
        } else {
            format!(
                "Health '{profile}': ERROR ({})",
                res.error.unwrap_or_else(|| "sin respuesta".to_string())
            )
        };
        let _ = tx.send(TuiEvent::OpFinished {
            ok_msg: Some(summary),
            err_msg: None,
            refresh: true,
        });
    });
}

fn spawn_create_task(app: &mut AppState, profile_name: String, recreate: bool) {
    if app.busy_label.is_some() {
        return;
    }
    let Some(cloud_cfg) = app.cfg.cloud.clone() else {
        return;
    };
    let Some(profile_cfg) = app.cfg.profiles.get(&profile_name).cloned() else {
        return;
    };
    let ctrl_ports = cfg_control_ports_for_profile(&app.cfg, &profile_cfg);
    let action = if recreate { "Recreando" } else { "Creando" };
    app.busy_label = Some(format!("{action} instancia cloud para '{profile_name}'..."));

    let tx = app.tx.clone();
    tokio::spawn(async move {
        let (prog_tx, mut prog_rx) = mpsc::unbounded_channel::<String>();
        let fwd_tx = tx.clone();
        tokio::spawn(async move {
            while let Some(msg) = prog_rx.recv().await {
                let _ = fwd_tx.send(TuiEvent::Progress(msg));
            }
        });

        let result = match build_vultr_provider(&cloud_cfg) {
            Ok(provider) => {
                if recreate {
                    cloud_recreate_with_provider(
                        &provider,
                        &cloud_cfg,
                        &profile_name,
                        &profile_cfg,
                        &ctrl_ports,
                        Some(&prog_tx),
                    )
                    .await
                } else {
                    cloud_create_with_provider(
                        &provider,
                        &cloud_cfg,
                        &profile_name,
                        &profile_cfg,
                        None,
                        &ctrl_ports,
                        Some(&prog_tx),
                    )
                    .await
                }
            }
            Err(e) => Err(e),
        };
        drop(prog_tx);

        match result {
            Ok(st) => {
                let _ = tx.send(TuiEvent::OpFinished {
                    ok_msg: Some(format!(
                        "Instancia '{}' activa en {} ({}). {}",
                        st.instance_id, st.ip, st.region, BILLING_WARNING
                    )),
                    err_msg: None,
                    refresh: true,
                });
            }
            Err(e) => {
                let _ = tx.send(TuiEvent::OpFinished {
                    ok_msg: None,
                    err_msg: Some(format!("{e:#}")),
                    refresh: true,
                });
            }
        }
    });
}

fn spawn_destroy_task(app: &mut AppState, profile_name: String) {
    if app.busy_label.is_some() {
        return;
    }
    let Some(cloud_cfg) = app.cfg.cloud.clone() else {
        return;
    };
    app.busy_label = Some(format!("Destruyendo instancia cloud de '{profile_name}'..."));

    let tx = app.tx.clone();
    tokio::spawn(async move {
        let (prog_tx, mut prog_rx) = mpsc::unbounded_channel::<String>();
        let fwd_tx = tx.clone();
        tokio::spawn(async move {
            while let Some(msg) = prog_rx.recv().await {
                let _ = fwd_tx.send(TuiEvent::Progress(msg));
            }
        });

        let result = match build_vultr_provider(&cloud_cfg) {
            Ok(provider) => {
                cloud_destroy_with_provider(&provider, &profile_name, true, Some(&prog_tx)).await
            }
            Err(e) => Err(e),
        };
        drop(prog_tx);

        match result {
            Ok(()) => {
                let _ = tx.send(TuiEvent::OpFinished {
                    ok_msg: Some(format!("Instancia cloud de '{profile_name}' destruida.")),
                    err_msg: None,
                    refresh: true,
                });
            }
            Err(e) => {
                let _ = tx.send(TuiEvent::OpFinished {
                    ok_msg: None,
                    err_msg: Some(format!("{e:#}")),
                    refresh: true,
                });
            }
        }
    });
}

fn open_report_viewer_for_selected(app: &mut AppState) {
    if let Some(view) = app.selected_profile() {
        let rep = build_report(
            &view.name,
            &view.config,
            &view.runtime,
            view.cloud.as_ref(),
            None,
            None,
        );
        let md = render_markdown(&rep);
        let lines: Vec<String> = md.lines().map(ToString::to_string).collect();
        app.modal = Some(ModalKind::ReportViewer {
            title: format!(" Reporte Markdown: {} ", view.name),
            profile_name: Some(view.name.clone()),
            lines,
            scroll: 0,
        });
    }
}

fn execute_palette_command(app: &mut AppState, id: &str) {
    match id {
        "start" => match app.selected_endpoint() {
            EndpointSelection::Remote(ep) => {
                let prof = app.selected_profile_name().map(str::to_string);
                spawn_remote_op(app, ep, "start", serde_json::json!({"profile": prof}));
            }
            EndpointSelection::Local => {
                if let Some(name) = app.selected_profile_name().map(str::to_string) {
                    spawn_start_tunnel_task(app, name);
                }
            }
        },
        "attach" => {
            if let Some(name) = app.selected_profile_name().map(str::to_string) {
                spawn_attach_task(app, name);
            }
        }
        "stop" => match app.selected_endpoint() {
            EndpointSelection::Remote(ep) => {
                let prof = app.selected_profile_name().map(str::to_string);
                spawn_remote_op(app, ep, "stop", serde_json::json!({"profile": prof}));
            }
            EndpointSelection::Local => {
                if let Some(name) = app.selected_profile_name().map(str::to_string) {
                    spawn_stop_tunnel_task(app, name);
                }
            }
        },
        "session-start" => {
            if let Some(name) = app.selected_profile_name().map(str::to_string) {
                spawn_session_start_task(app, name);
            }
        }
        "health" => match app.selected_endpoint() {
            EndpointSelection::Remote(ep) => {
                let prof = app.selected_profile_name().map(str::to_string);
                spawn_remote_op(app, ep, "health", serde_json::json!({"profile": prof}));
            }
            EndpointSelection::Local => {
                if let Some(view) = app.selected_profile() {
                    spawn_health_task(app, view.name.clone(), view.config.effective_health_url());
                }
            }
        },
        "doctor" => trigger_doctor_action(app),
        "diag" => trigger_diag_action(app),
        "diag-export" => trigger_diag_export_action(app),
        "remote-probe" => match app.selected_endpoint() {
            EndpointSelection::Remote(ep) => {
                let prof = app.selected_profile_name().map(str::to_string);
                spawn_remote_op(app, ep, "probe_target", serde_json::json!({"profile": prof}));
            }
            EndpointSelection::Local => {
                app.modal = Some(ModalKind::Error {
                    title: "Selecciona un endpoint remoto".to_string(),
                    body: "Muévete al panel Endpoints (Tab) y selecciona un endpoint remoto para probe_target.".to_string(),
                });
            }
        },
        "remote-network" => match app.selected_endpoint() {
            EndpointSelection::Remote(ep) => spawn_remote_network_viewer(app, ep),
            EndpointSelection::Local => {
                app.modal = Some(ModalKind::Error {
                    title: "Selecciona un endpoint remoto".to_string(),
                    body: "Muévete al panel Endpoints (Tab) y selecciona un endpoint remoto para consultar su red.".to_string(),
                });
            }
        },
        "remote-reload" => match app.selected_endpoint() {
            EndpointSelection::Remote(ep) => {
                app.modal = Some(ModalKind::ConfirmRemoteAdmin {
                    endpoint: ep.clone(),
                    method: "reload_config",
                    params: serde_json::json!({"confirmed": true}),
                    summary: format!(
                        "Se solicitará a '{ep}' recargar tether.toml y reiniciar sus workers.\nRequiere allow_remote_admin = true."
                    ),
                });
            }
            EndpointSelection::Local => {
                app.refresh_data();
                app.set_toast("Configuración refrescada localmente", Color::Cyan);
            }
        },
        "remote-restart" => match app.selected_endpoint() {
            EndpointSelection::Remote(ep) => {
                let prof = app.selected_profile_name().map(str::to_string);
                app.modal = Some(ModalKind::ConfirmRemoteAdmin {
                    endpoint: ep.clone(),
                    method: "restart_profile",
                    params: serde_json::json!({"profile": prof, "confirmed": true}),
                    summary: format!(
                        "Se solicitará a '{ep}' reiniciar el perfil '{}'.\nRequiere allow_remote_admin = true.",
                        app.selected_profile_name().unwrap_or("(default)")
                    ),
                });
            }
            EndpointSelection::Local => {
                if let Some(name) = app.selected_profile_name().map(str::to_string) {
                    spawn_start_tunnel_task(app, name);
                }
            }
        },
        "remote-edit" => open_remote_admin_editor(app),
        "remote-restart-agent" => match app.selected_endpoint() {
            EndpointSelection::Remote(ep) => {
                app.modal = Some(ModalKind::ConfirmRemoteAdmin {
                    endpoint: ep.clone(),
                    method: "restart_agent",
                    params: serde_json::json!({"confirmed": true}),
                    summary: format!(
                        "Se ordenará a '{ep}' recargar y reconectar su canal de control.\nRequiere allow_remote_admin = true."
                    ),
                });
            }
            EndpointSelection::Local => {
                app.modal = Some(ModalKind::Error {
                    title: "Selecciona un endpoint remoto".to_string(),
                    body: "Muévete al panel Endpoints (Tab) y elige un endpoint remoto para reiniciar su agente.".to_string(),
                });
            }
        },
        "service-manager" => open_service_wizard(app),
        "cloud-create" => {
            if let Some(view) = app.selected_profile() {
                if app.cfg.cloud.is_none() {
                    app.modal = Some(ModalKind::Error {
                        title: "Cloud no configurado".to_string(),
                        body: "Agrega [cloud] en tether.toml para crear o recrear instancias."
                            .to_string(),
                    });
                } else {
                    app.modal = Some(ModalKind::ConfirmCreate {
                        profile: view.name.clone(),
                        exists: view.cloud.is_some(),
                    });
                }
            }
        }
        "cloud-destroy" => match app.selected_endpoint() {
            EndpointSelection::Remote(ep) => {
                let prof = app
                    .selected_profile_name()
                    .unwrap_or("lab-http")
                    .to_string();
                app.modal = Some(ModalKind::ConfirmDestroy {
                    profile: prof,
                    instance_id: None,
                    remote_endpoint: Some(ep),
                    step: 1,
                });
            }
            EndpointSelection::Local => {
                if let Some(view) = app.selected_profile() {
                    app.modal = Some(ModalKind::ConfirmDestroy {
                        profile: view.name.clone(),
                        instance_id: view.cloud.as_ref().map(|c| c.instance_id.clone()),
                        remote_endpoint: None,
                        step: 1,
                    });
                }
            }
        },
        "cloud-reap" => {
            if app.cfg.cloud.is_none() {
                app.modal = Some(ModalKind::Error {
                    title: "Cloud no configurado".to_string(),
                    body: "Agrega [cloud] en tether.toml para buscar huérfanas.".to_string(),
                });
            } else {
                let prefix = app
                    .selected_profile()
                    .map(|p| p.config.label_prefix.clone())
                    .unwrap_or_else(|| "tether".to_string());
                app.modal = Some(ModalKind::ConfirmReap { prefix });
            }
        }
        "cloud-dns" => {
            if let Some(name) = app.selected_profile_name().map(str::to_string) {
                spawn_update_dns_task(app, name);
            }
        }
        "remote-logs" => match app.selected_endpoint() {
            EndpointSelection::Remote(ep) => spawn_remote_logs_viewer(app, ep),
            EndpointSelection::Local => {
                app.focus = FocusPanel::Logs;
                app.log_scroll = 0;
            }
        },
        "report" => open_report_viewer_for_selected(app),
        "new-profile" => app.modal = Some(build_new_profile_wizard()),
        "edit-profile" => {
            if let Some(view) = app.selected_profile() {
                app.modal = Some(build_editor_modal(&view.name, &view.config));
            }
        }
        "clean" => {
            if let Some(name) = app.selected_profile_name().map(str::to_string) {
                app.modal = Some(ModalKind::ConfirmClean { profile: name });
            }
        }
        "panic" => {
            let active_tunnels = app.active_tunnel_count();
            let ephemeral_clouds = app
                .profiles
                .iter()
                .filter(|p| p.cloud.is_some() && p.config.is_ephemeral())
                .count();
            app.modal = Some(ModalKind::ConfirmPanic {
                active_tunnels,
                ephemeral_clouds,
            });
        }
        "refresh" => {
            app.refresh_data();
            spawn_remote_poll(app);
            app.set_toast("Estado refrescado", Color::Cyan);
        }
        "check-update" => {
            if app.busy_label.is_some() {
                return;
            }
            app.busy_label = Some("Consultando GitHub Releases...".to_string());
            let tx = app.tx.clone();
            tokio::spawn(async move {
                match crate::update::check_latest_release(None).await {
                    Ok(res) if res.update_available => {
                        let _ = tx.send(TuiEvent::OpFinished {
                            ok_msg: Some(format!(
                                "Nueva versión disponible: v{} (actual: v{}). Ejecuta: tetherctl update",
                                res.latest_version, res.current_version
                            )),
                            err_msg: None,
                            refresh: false,
                        });
                    }
                    Ok(res) => {
                        let _ = tx.send(TuiEvent::OpFinished {
                            ok_msg: Some(format!(
                                "Ya estás en la última versión (v{}).",
                                res.current_version
                            )),
                            err_msg: None,
                            refresh: false,
                        });
                    }
                    Err(e) => {
                        let _ = tx.send(TuiEvent::OpFinished {
                            ok_msg: None,
                            err_msg: Some(format!("No se pudo comprobar actualización: {e}")),
                            refresh: false,
                        });
                    }
                }
            });
        }
        "help" => app.modal = Some(ModalKind::Help),
        _ => {}
    }
}

fn spawn_doctor_task(app: &mut AppState, profile_name: String) {
    if app.busy_label.is_some() {
        return;
    }
    app.busy_label = Some(format!("Diagnóstico doctor '{profile_name}'..."));
    let cfg_path = app.config_path.clone();
    let cfg = app.cfg.clone();
    let tx = app.tx.clone();
    tokio::spawn(async move {
        let rep = run_doctor(&cfg_path, &cfg, &profile_name, false).await;
        let lines = format_doctor_lines(&rep);
        let _ = tx.send(TuiEvent::ShowDoctor {
            title: format!(" Doctor preflight: {profile_name} "),
            lines,
        });
    });
}

fn trigger_doctor_action(app: &mut AppState) {
    match app.selected_endpoint() {
        EndpointSelection::Remote(ep) => {
            let prof = app.selected_profile_name().map(str::to_string);
            spawn_remote_doctor_task(app, ep, prof);
        }
        EndpointSelection::Local => {
            if let Some(name) = app.selected_profile_name().map(str::to_string) {
                spawn_doctor_task(app, name);
            }
        }
    }
}

fn trigger_diag_action(app: &mut AppState) {
    match app.selected_endpoint() {
        EndpointSelection::Remote(ep) => {
            let prof = app.selected_profile_name().map(str::to_string);
            spawn_remote_diag_task(app, ep, prof);
        }
        EndpointSelection::Local => {
            if let Some(name) = app.selected_profile_name().map(str::to_string) {
                spawn_local_diag_task(app, name);
            }
        }
    }
}

fn trigger_diag_export_action(app: &mut AppState) {
    match app.selected_endpoint() {
        EndpointSelection::Remote(ep) => {
            let prof = app.selected_profile_name().map(str::to_string);
            spawn_remote_diag_pull_task(app, ep, prof);
        }
        EndpointSelection::Local => {
            let prof = app.selected_profile_name().map(str::to_string);
            let fname = format!("diag-{}.tar.gz", prof.as_deref().unwrap_or("all"));
            let out_path = PathBuf::from(&fname);
            match export_diag_bundle(prof.as_deref(), &out_path) {
                Ok(summary) => {
                    let msg = format!(
                        "Paquete guardado: {} ({} bytes)",
                        summary.out_path, summary.total_bytes
                    );
                    app.set_toast(msg.clone(), Color::Green);
                    app.push_app_log(msg);
                }
                Err(e) => {
                    app.modal = Some(ModalKind::Error {
                        title: "Error exportando diag".to_string(),
                        body: sanitize_text(&e.to_string()),
                    });
                }
            }
        }
    }
}

fn friendly_check_label(name: &str) -> &'static str {
    match name {
        "config" => "Configuración",
        "identity_file" => "Llave SSH",
        "agent_token_file" => "Token agente",
        "dns" => "Resolución DNS",
        "ssh_tcp" => "Puerto SSH VPS",
        "ssh_banner" => "Servidor SSH",
        "known_hosts" => "Huella del VPS",
        "health_url" => "Portal web",
        "link" => "Tarjeta de red",
        "dhcp" => "Dirección IP",
        "port_conflict" => "Puerto local",
        "target_tcp" => "Túnel activo",
        "vps_ssh_port" => "Acceso al VPS",
        "reverse_target" => "Destino interno",
        "dns_internal" => "DNS interno",
        _ => "Comprobación",
    }
}

fn summarize_check_detail(name: &str, detail: &str) -> String {
    let trimmed = detail.trim();
    match name {
        "link" => {
            // Keep "<iface> <STATE>" and strip noisy <BROADCAST,MULTICAST,...> flags.
            let mut parts = trimmed.split_whitespace();
            if let (Some(iface), Some(state)) = (parts.next(), parts.next()) {
                return format!("{iface} {state}");
            }
            trimmed.to_string()
        }
        "dhcp" => {
            // Show interface and primary IPv4 (or first address) so IPv6 blocks don't wrap awkwardly.
            let mut parts = trimmed.split_whitespace();
            if let (Some(iface), Some(state)) = (parts.next(), parts.next()) {
                let addrs: Vec<&str> = parts.collect();
                let ipv4 = addrs.iter().copied().find(|a| a.contains('.'));
                if let Some(ip) = ipv4 {
                    return format!("{iface} ({state}) · IPv4 {ip}");
                }
                if let Some(first) = addrs.first() {
                    return format!("{iface} ({state}) · {first}");
                }
            }
            trimmed.to_string()
        }
        _ => trimmed.to_string(),
    }
}

fn summarize_network_for_humans(net: &crate::diag::NetworkSnapshot) -> Vec<(String, Color)> {
    let mut out = Vec::new();
    let up_ifaces: Vec<(&str, String)> = net
        .addrs
        .iter()
        .filter_map(|line| {
            let mut parts = line.split_whitespace();
            let iface = parts.next()?;
            let state = parts.next()?;
            if iface == "lo" || !state.eq_ignore_ascii_case("UP") {
                return None;
            }
            let ipv4 = parts
                .find(|t| t.contains('.'))
                .unwrap_or("sin IPv4")
                .to_string();
            Some((iface, ipv4))
        })
        .collect();

    if let Some((iface, ipv4)) = up_ifaces.first() {
        out.push((
            format!("  Conexión activa: {iface} (IP {ipv4})"),
            Color::Green,
        ));
    } else {
        out.push((
            "  Sin interfaz de red activa con dirección IP.".to_string(),
            Color::Red,
        ));
    }

    let gw = net.routes.iter().find_map(|r| {
        if !r.starts_with("default ") {
            return None;
        }
        let tokens: Vec<&str> = r.split_whitespace().collect();
        tokens
            .windows(2)
            .find(|w| w[0] == "via")
            .map(|w| w[1].to_string())
    });
    let dns = net.resolv_conf.iter().find_map(|line| {
        line.trim()
            .strip_prefix("nameserver ")
            .map(|s| s.trim().to_string())
    });
    if gw.is_some() || dns.is_some() {
        out.push((
            format!(
                "  Salida internet: puerta de enlace {} · DNS {}",
                gw.as_deref().unwrap_or("-"),
                dns.as_deref().unwrap_or("-")
            ),
            Color::White,
        ));
    }

    let down_ifaces: Vec<&str> = net
        .links
        .iter()
        .filter_map(|line| {
            let mut parts = line.split_whitespace();
            let iface = parts.next()?;
            let state = parts.next()?;
            if iface != "lo" && state.eq_ignore_ascii_case("DOWN") {
                Some(iface)
            } else {
                None
            }
        })
        .collect();
    if !down_ifaces.is_empty() && !up_ifaces.is_empty() {
        out.push((
            format!(
                "  Nota: {} sin cable conectado (normal si usas Wi-Fi).",
                down_ifaces.join(", ")
            ),
            Color::DarkGray,
        ));
    }
    out
}

fn format_doctor_lines(rep: &DoctorReport) -> Vec<(String, Color)> {
    let pass_count = rep
        .checks
        .iter()
        .filter(|c| c.status == CheckStatus::Pass)
        .count();
    let warn_count = rep
        .checks
        .iter()
        .filter(|c| c.status == CheckStatus::Warn)
        .count();
    let fail_count = rep
        .checks
        .iter()
        .filter(|c| c.status == CheckStatus::Fail)
        .count();

    let (banner, banner_col) = if fail_count > 0 {
        (
            format!(
                "RESULTADO ({}): CON FALLOS ({fail_count} fallo(s), {pass_count}/{} OK)",
                rep.profile,
                rep.checks.len()
            ),
            Color::Red,
        )
    } else if warn_count > 0 {
        (
            format!(
                "RESULTADO ({}): OK CON AVISOS ({warn_count} aviso(s), {pass_count}/{} OK)",
                rep.profile,
                rep.checks.len()
            ),
            Color::Yellow,
        )
    } else {
        (
            format!(
                "RESULTADO ({}): TODO OK ({pass_count}/{} pruebas superadas)",
                rep.profile,
                rep.checks.len()
            ),
            Color::Green,
        )
    };

    let mut lines = Vec::with_capacity(rep.checks.len() + rep.suggested_actions.len() + 6);
    lines.push((banner, banner_col));
    lines.push((String::new(), Color::Gray));
    for chk in &rep.checks {
        let (tag, col) = match chk.status {
            CheckStatus::Pass => ("OK   ", Color::Green),
            CheckStatus::Warn => ("AVISO", Color::Yellow),
            CheckStatus::Fail => ("FALLO", Color::Red),
        };
        let label = friendly_check_label(&chk.name);
        let detail = summarize_check_detail(&chk.name, &chk.detail);
        lines.push((format!("[{tag}] {:16} {detail}", label), col));
    }
    if !rep.suggested_actions.is_empty() {
        lines.push((String::new(), Color::Gray));
        lines.push(("Qué hacer ahora:".to_string(), Color::Cyan));
        for act in &rep.suggested_actions {
            lines.push((format!("  • {act}"), Color::Yellow));
        }
    }
    lines
}

fn build_diag_tab_lines(snap: &DiagSnapshot, tab: usize) -> Vec<(String, Color)> {
    let mut lines = Vec::new();
    match tab {
        0 => {
            let total = snap.checks.len();
            let pass_n = snap
                .checks
                .iter()
                .filter(|c| c.status == CheckStatus::Pass)
                .count();
            let warn_n = snap
                .checks
                .iter()
                .filter(|c| c.status == CheckStatus::Warn)
                .count();
            let fail_n = snap
                .checks
                .iter()
                .filter(|c| c.status == CheckStatus::Fail)
                .count();

            let (verdict, verdict_col) = if fail_n > 0 {
                (
                    format!("RESULTADO: CON FALLOS ({fail_n} fallo(s), {pass_n}/{total} OK)"),
                    Color::Red,
                )
            } else if warn_n > 0 {
                (
                    format!("RESULTADO: OK CON AVISOS ({warn_n} aviso(s), {pass_n}/{total} OK)"),
                    Color::Yellow,
                )
            } else {
                (
                    format!("RESULTADO: TODO OK ({pass_n}/{total} pruebas superadas)"),
                    Color::Green,
                )
            };
            lines.push((verdict, verdict_col));
            lines.push((
                format!(
                    "Perfil: {} · Equipo: {} · {} · motivo: {}",
                    snap.profile, snap.host.hostname, snap.host.os, snap.reason
                ),
                Color::Cyan,
            ));
            let short_ts = snap.timestamp.split('.').next().unwrap_or(&snap.timestamp);
            lines.push((
                format!(
                    "Fecha: {short_ts} UTC · tetherctl v{} · SHA-256: {}...",
                    snap.tetherctl_version,
                    &snap.snapshot_sha256[..12.min(snap.snapshot_sha256.len())]
                ),
                Color::DarkGray,
            ));
            lines.push((String::new(), Color::Gray));
            for chk in &snap.checks {
                let (tag, col) = match chk.status {
                    CheckStatus::Pass => ("OK   ", Color::Green),
                    CheckStatus::Warn => ("AVISO", Color::Yellow),
                    CheckStatus::Fail => ("FALLO", Color::Red),
                };
                let label = friendly_check_label(&chk.name);
                let detail = summarize_check_detail(&chk.name, &chk.detail);
                lines.push((format!("[{tag}] {:16} {detail}", label), col));
            }
        }
        1 => {
            lines.push(("── Resumen rápido de red ──".to_string(), Color::Cyan));
            lines.extend(summarize_network_for_humans(&snap.network));
            lines.push((String::new(), Color::Gray));

            let push_section = |out: &mut Vec<(String, Color)>, title: &str, items: &[String]| {
                out.push((format!("── {title} ──"), Color::Cyan));
                if items.is_empty() {
                    out.push(("  (sin datos capturados)".to_string(), Color::DarkGray));
                } else {
                    for it in items {
                        let col = if it.contains(" DOWN ") || it.contains("Link detected: no") {
                            Color::DarkGray
                        } else if it.contains(" UP ") || it.contains("Link detected: yes") {
                            Color::Green
                        } else {
                            Color::White
                        };
                        out.push((format!("  {it}"), col));
                    }
                }
                out.push((String::new(), Color::Gray));
            };
            push_section(&mut lines, "Interfaces de red", &snap.network.links);
            push_section(&mut lines, "Direcciones IP", &snap.network.addrs);
            push_section(&mut lines, "Rutas de salida", &snap.network.routes);
            push_section(&mut lines, "Servidores DNS", &snap.network.resolv_conf);
            push_section(&mut lines, "Enlace físico (ethtool)", &snap.network.ethtool);
            push_section(&mut lines, "NetworkManager (nmcli)", &snap.network.nmcli);
            push_section(&mut lines, "Pistas DHCP / 802.1X", &snap.network.dhcp_hints);
            push_section(&mut lines, "Puertos locales en escucha", &snap.network.listeners);
        }
        2 => {
            lines.push(("── Estado del Agente y Perfil ──".to_string(), Color::Cyan));
            if let Some(ag) = &snap.services.agent_state {
                let conn_txt = if ag.connected {
                    "conectado"
                } else {
                    "desconectado"
                };
                lines.push((
                    format!(
                        "  Agente '{}' · VPS: {} · Canal de control: {} · Error: {}",
                        ag.name,
                        ag.ssh_host,
                        conn_txt,
                        ag.last_error.as_deref().unwrap_or("ninguno")
                    ),
                    if ag.connected { Color::Green } else { Color::Yellow },
                ));
            } else {
                lines.push((
                    "  Agente local: no configurado en este equipo (modo controlador).".to_string(),
                    Color::DarkGray,
                ));
            }
            if let Some(pr) = &snap.services.profile_state {
                let state_txt = match pr.state {
                    TunnelState::Running => "activo",
                    TunnelState::Reconnecting => "reconectando",
                    TunnelState::Stopped => "detenido",
                };
                let port_txt = pr
                    .active_tunnel_port
                    .map(|p| p.to_string())
                    .unwrap_or_else(|| "-".to_string());
                lines.push((
                    format!(
                        "  Perfil '{}' (modo {}) · Estado: {} · Puerto SSH: {} · Reconexiones: {}",
                        pr.profile, pr.mode, state_txt, port_txt, pr.restart_count
                    ),
                    if pr.state == TunnelState::Running {
                        Color::Green
                    } else {
                        Color::Yellow
                    },
                ));
            }
            lines.push((String::new(), Color::Gray));
            lines.push(("── Servicio del sistema (systemd / Windows) ──".to_string(), Color::Cyan));
            if snap.services.service_status.is_empty() {
                lines.push(("  (sin datos de servicio)".to_string(), Color::DarkGray));
            } else {
                for l in &snap.services.service_status {
                    let col = if l.contains("active (running)") || l.contains("[systemd --") {
                        Color::Green
                    } else if l.contains("failed") || l.contains("inactive") {
                        Color::Yellow
                    } else if l.contains("no instalado") {
                        Color::DarkGray
                    } else {
                        Color::White
                    };
                    lines.push((format!("  {l}"), col));
                }
            }
            lines.push((String::new(), Color::Gray));
            lines.push((
                "── Registros recientes (más reciente abajo · UTC) ──".to_string(),
                Color::Cyan,
            ));
            let mut raw_logs: Vec<(String, usize, String)> = snap
                .services
                .journal_tail
                .iter()
                .chain(snap.logs_tail.iter())
                .map(|l| sanitize_text(l))
                .filter(|l| {
                    let tr = l.trim();
                    !tr.is_empty() && !tr.starts_with("-- No entries --")
                })
                .enumerate()
                .map(|(idx, l)| (extract_log_sort_key(&l), idx, l))
                .collect();
            raw_logs.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
            if raw_logs.is_empty() {
                lines.push(("  (sin registros recientes)".to_string(), Color::DarkGray));
            } else {
                for (_, _, raw) in raw_logs {
                    let (ts, level, msg) = format_log_line_for_tui(&raw);
                    let col = match level {
                        "ERROR" => Color::Red,
                        "WARN" => Color::Yellow,
                        _ => Color::Gray,
                    };
                    let ts_prefix = ts.map(|t| format!("[{t}] ")).unwrap_or_default();
                    let lvl_short = match level {
                        "ERROR" => "ERR",
                        "WARN" => "WRN",
                        "DEBUG" | "TRACE" => "DBG",
                        _ => "INF",
                    };
                    lines.push((format!("  {ts_prefix}{lvl_short} {msg}"), col));
                }
            }
        }
        _ => {
            lines.push(("── Diagnóstico y próximos pasos ──".to_string(), Color::Cyan));
            if snap.suggested_actions.is_empty() {
                lines.push((
                    "  Todo está sano: no necesitas hacer ningún cambio ahora.".to_string(),
                    Color::Green,
                ));
            } else {
                for (i, act) in snap.suggested_actions.iter().enumerate() {
                    lines.push((format!("  {}. {act}", i + 1), Color::Yellow));
                }
            }
            lines.push((String::new(), Color::Gray));
            lines.push(("── Qué hacer según el síntoma ──".to_string(), Color::Cyan));
            lines.push((
                "  1. El otro equipo responde por canal de control -> Pulsa [E] para editarlo o [D] para doctor remoto."
                    .to_string(),
                Color::White,
            ));
            lines.push((
                "  2. Tu salto local dice OK pero el remoto aparece CAIDO -> El PC remoto está apagado o sin red; revisa en VPS `ss -tlnp`."
                    .to_string(),
                Color::White,
            ));
            lines.push((
                "  3. Equipo sin internet (Salvavidas USB) -> Pulsa [e] para exportar .tar.gz con SHA256SUMS y traerlo en USB."
                    .to_string(),
                Color::Green,
            ));
        }
    }
    lines
}

fn spawn_attach_task(app: &mut AppState, profile_name: String) {
    if app.busy_label.is_some() {
        return;
    }
    let Some(view) = app.profiles.iter().find(|v| v.name == profile_name) else {
        return;
    };
    if view.config.mode != TunnelMode::Local {
        app.modal = Some(ModalKind::Error {
            title: "Modo incompatible para attach".to_string(),
            body: format!(
                "El perfil '{}' está en modo '{}'. 'attach' solo aplica a perfiles en modo 'local' (-L).",
                view.name, view.config.mode
            ),
        });
        return;
    }
    let prof = view.config.clone();
    let cfg_path = app.config_path.clone();
    let tx = app.tx.clone();
    let health_url = prof.effective_health_url();
    app.busy_label = Some(format!(
        "attach '{profile_name}' esperando {} (máx 60s)...",
        prof.remote_bind
    ));
    tokio::spawn(async move {
        match wait_for_remote_bind(&profile_name, &prof, true, 60).await {
            Ok((host, port)) => {
                let _ = tx.send(TuiEvent::Progress(format!(
                    "Remoto listo en {host}:{port}; abriendo salto local..."
                )));
                match spawn_detached_supervisor(&cfg_path, &profile_name) {
                    Ok(pid) => {
                        let _ = tx.send(TuiEvent::OpFinished {
                            ok_msg: Some(format!(
                                "attach '{profile_name}' activo (PID {pid}) -> URL lista: {health_url}"
                            )),
                            err_msg: None,
                            refresh: true,
                        });
                    }
                    Err(e) => {
                        let _ = tx.send(TuiEvent::OpFinished {
                            ok_msg: None,
                            err_msg: Some(format!("No se pudo lanzar supervisor attach: {e:#}")),
                            refresh: true,
                        });
                    }
                }
            }
            Err(e) => {
                let _ = tx.send(TuiEvent::OpFinished {
                    ok_msg: None,
                    err_msg: Some(format!("{e:#}")),
                    refresh: true,
                });
            }
        }
    });
}

fn open_remote_admin_editor(app: &mut AppState) {
    match app.selected_endpoint() {
        EndpointSelection::Remote(ep) => {
            let prof_name = app
                .selected_profile_name()
                .unwrap_or("lab-remote-linux")
                .to_string();
            let prof_opt = app.selected_profile().map(|p| &p.config);
            app.modal = Some(build_remote_admin_editor_modal(&ep, &prof_name, prof_opt));
        }
        EndpointSelection::Local => {
            app.modal = Some(ModalKind::Error {
                title: "Selecciona un endpoint remoto".to_string(),
                body: "Muévete al panel Endpoints (Tab) y selecciona un endpoint remoto para remediarlo vía RPC.".to_string(),
            });
        }
    }
}

fn build_remote_admin_editor_modal(
    endpoint: &str,
    profile_name: &str,
    prof: Option<&ProfileConfig>,
) -> ModalKind {
    let make_field = |val: &str| -> TextArea<'static> {
        let mut ta = TextArea::from([val.to_string()]);
        ta.set_cursor_line_style(Style::default());
        ta
    };
    let fields = vec![
        ("Perfil remoto", make_field(profile_name)),
        (
            "local_bind",
            make_field(prof.map(|p| p.local_bind.as_str()).unwrap_or("")),
        ),
        (
            "health_url",
            make_field(
                prof.and_then(|p| p.health_url.as_deref())
                    .unwrap_or(""),
            ),
        ),
        ("tunnel_ports", make_field("")),
        ("forget_host_key", make_field("")),
    ];
    ModalKind::RemoteAdminEditor {
        endpoint: endpoint.to_string(),
        field_idx: 1,
        fields,
        validation_err: None,
    }
}

fn prepare_remote_admin_batch(
    endpoint: &str,
    fields: &[(&'static str, TextArea<'static>)],
) -> Result<RemoteAdminBatch> {
    let val = |i: usize| {
        fields
            .get(i)
            .and_then(|(_, ta)| ta.lines().first())
            .map(|s| s.trim().to_string())
            .unwrap_or_default()
    };
    let profile = val(0);
    if profile.is_empty() {
        anyhow::bail!("El nombre de perfil remoto es obligatorio.");
    }
    let lb_raw = val(1);
    let local_bind = if lb_raw.is_empty() {
        None
    } else {
        parse_host_port(&lb_raw)?;
        Some(lb_raw)
    };
    let hu_raw = val(2);
    let health_url = if hu_raw.is_empty() {
        None
    } else if !hu_raw.starts_with("http://") && !hu_raw.starts_with("https://") {
        anyhow::bail!("health_url debe empezar por http:// o https://");
    } else {
        Some(hu_raw)
    };
    let tp_raw = val(3);
    let tunnel_ports_json = if tp_raw.is_empty() {
        None
    } else {
        let mut parsed = Vec::new();
        for tok in tp_raw.split(',') {
            let trimmed = tok.trim();
            if trimmed.is_empty() {
                continue;
            }
            let p: u16 = trimmed
                .parse()
                .map_err(|_| anyhow::anyhow!("Puerto inválido en tunnel_ports: '{trimmed}'"))?;
            if p == 0 {
                anyhow::bail!("El puerto no puede ser 0.");
            }
            parsed.push(p);
        }
        if parsed.is_empty() {
            anyhow::bail!("tunnel_ports debe contener al menos un puerto válido.");
        }
        Some(serde_json::to_string(&parsed)?)
    };
    let fhk_raw = val(4);
    let forget_host_key = if fhk_raw.is_empty() { None } else { Some(fhk_raw) };

    if local_bind.is_none()
        && health_url.is_none()
        && tunnel_ports_json.is_none()
        && forget_host_key.is_none()
    {
        anyhow::bail!("Completa al menos un campo para aplicar en '{endpoint}'.");
    }

    let mut parts = Vec::new();
    if let Some(lb) = &local_bind {
        parts.push(format!("set_local_bind({lb})"));
    }
    if let Some(hu) = &health_url {
        parts.push(format!("set_profile_option(health_url={hu})"));
    }
    if let Some(tp) = &tunnel_ports_json {
        parts.push(format!("set_profile_option(tunnel_ports={tp})"));
    }
    if local_bind.is_some() || health_url.is_some() || tunnel_ports_json.is_some() {
        parts.push("reload_config".to_string());
    }
    if let Some(hk) = &forget_host_key {
        parts.push(format!("forget_host_key({hk})"));
    }

    Ok(RemoteAdminBatch {
        endpoint: endpoint.to_string(),
        profile: profile.clone(),
        local_bind,
        health_url,
        tunnel_ports_json,
        forget_host_key,
        summary: format!(
            "Se aplicarán sobre '{endpoint}' (perfil '{profile}'):\n• {}\nRequiere allow_remote_admin = true (se registra en audit.log).",
            parts.join("\n• ")
        ),
    })
}

fn spawn_remote_admin_batch(app: &mut AppState, batch: RemoteAdminBatch) {
    if app.busy_label.is_some() {
        return;
    }
    let target = match resolve_remote_target(
        &app.cfg,
        Some(&batch.endpoint),
        Some(&batch.profile),
    ) {
        Ok(t) => t,
        Err(e) => {
            app.modal = Some(ModalKind::Error {
                title: "Endpoint inválido".to_string(),
                body: sanitize_text(&e.to_string()),
            });
            return;
        }
    };
    app.busy_label = Some(format!("Aplicando remediación en '{}'...", batch.endpoint));
    let tx = app.tx.clone();
    tokio::spawn(async move {
        let mut applied = Vec::new();
        let mut need_reload = false;
        if let Some(lb) = batch.local_bind {
            if let Err(e) = call_remote_rpc(
                &target,
                "set_local_bind",
                serde_json::json!({"profile": batch.profile, "bind": lb, "confirmed": true}),
            )
            .await
            {
                let _ = tx.send(TuiEvent::OpFinished {
                    ok_msg: None,
                    err_msg: Some(format!("set_local_bind falló: {e:#}")),
                    refresh: true,
                });
                return;
            }
            applied.push("set_local_bind");
            need_reload = true;
        }
        if let Some(hu) = batch.health_url {
            if let Err(e) = call_remote_rpc(
                &target,
                "set_profile_option",
                serde_json::json!({"profile": batch.profile, "key": "health_url", "value": hu, "confirmed": true}),
            )
            .await
            {
                let _ = tx.send(TuiEvent::OpFinished {
                    ok_msg: None,
                    err_msg: Some(format!("set health_url falló: {e:#}")),
                    refresh: true,
                });
                return;
            }
            applied.push("health_url");
            need_reload = true;
        }
        if let Some(tp) = batch.tunnel_ports_json {
            if let Err(e) = call_remote_rpc(
                &target,
                "set_profile_option",
                serde_json::json!({"profile": batch.profile, "key": "tunnel_ports", "value": tp, "confirmed": true}),
            )
            .await
            {
                let _ = tx.send(TuiEvent::OpFinished {
                    ok_msg: None,
                    err_msg: Some(format!("set tunnel_ports falló: {e:#}")),
                    refresh: true,
                });
                return;
            }
            applied.push("tunnel_ports");
            need_reload = true;
        }
        if need_reload {
            if let Err(e) = call_remote_rpc(
                &target,
                "reload_config",
                serde_json::json!({"confirmed": true}),
            )
            .await
            {
                let _ = tx.send(TuiEvent::OpFinished {
                    ok_msg: None,
                    err_msg: Some(format!("reload_config falló: {e:#}")),
                    refresh: true,
                });
                return;
            }
            applied.push("reload_config");
        }
        if let Some(host) = batch.forget_host_key {
            if let Err(e) = call_remote_rpc(
                &target,
                "forget_host_key",
                serde_json::json!({"host": host, "confirmed": true}),
            )
            .await
            {
                let _ = tx.send(TuiEvent::OpFinished {
                    ok_msg: None,
                    err_msg: Some(format!("forget_host_key falló: {e:#}")),
                    refresh: true,
                });
                return;
            }
            applied.push("forget_host_key");
        }
        let _ = tx.send(TuiEvent::OpFinished {
            ok_msg: Some(format!(
                "Remediación aplicada en '{}': {}",
                batch.endpoint,
                applied.join(", ")
            )),
            err_msg: None,
            refresh: true,
        });
    });
}

fn render_service_preview(
    cfg: &Config,
    cfg_path: &Path,
    profile: &str,
    kind: ServiceKind,
    system_scope: bool,
) -> Vec<String> {
    let target_probe = match kind {
        ServiceKind::Agent => cfg
            .agent
            .as_ref()
            .map(|a| (a.ssh_host.clone(), a.effective_tunnel_ports(&cfg.profiles))),
        ServiceKind::Tunnel => cfg
            .profiles
            .get(profile)
            .map(|p| (p.ssh_host.clone(), p.effective_tunnel_ports())),
        ServiceKind::Watchdog => None,
    };
    match ServiceSpec::build(profile, cfg_path, system_scope, kind, target_probe) {
        Ok(spec) => {
            let mut lines = vec![format!("Resumen: {}", render_service_summary(&spec)), String::new()];
            lines.extend(render_service_definition(&spec).lines().map(ToString::to_string));
            lines
        }
        Err(e) => vec![format!("Error generando vista previa: {e}")],
    }
}

fn open_service_wizard(app: &mut AppState) {
    let profile = app
        .selected_profile_name()
        .unwrap_or("lab-http")
        .to_string();
    let remote_endpoint = match app.selected_endpoint() {
        EndpointSelection::Local => None,
        EndpointSelection::Remote(ep) => Some(ep),
    };
    let kind = if app
        .cfg
        .agent
        .as_ref()
        .is_some_and(|a| a.profiles.iter().any(|p| p == &profile))
    {
        ServiceKind::Agent
    } else {
        ServiceKind::Tunnel
    };
    let system_scope = true;
    let preview_lines =
        render_service_preview(&app.cfg, &app.config_path, &profile, kind, system_scope);
    app.modal = Some(ModalKind::ServiceWizard {
        remote_endpoint,
        profile,
        kind,
        system_scope,
        preview_lines,
        scroll: 0,
    });
}

fn spawn_local_service_op(
    app: &mut AppState,
    profile: String,
    kind: ServiceKind,
    system_scope: bool,
    install: bool,
) {
    if install
        && kind == ServiceKind::Tunnel
        && let Err(conflict) = check_install_service_profile_conflict(&app.cfg, &profile, false)
    {
        app.modal = Some(ModalKind::Error {
            title: "Perfil supervisado por el agente".to_string(),
            body: format!(
                "{}\nSugerencia: pulsa 't' para cambiar Tipo a Agente (`{}`).",
                conflict.message, conflict.hint
            ),
        });
        return;
    }
    let cfg_path = app.config_path.clone();
    let probe = match kind {
        ServiceKind::Agent => app
            .cfg
            .agent
            .as_ref()
            .map(|a| (a.ssh_host.clone(), a.effective_tunnel_ports(&app.cfg.profiles))),
        ServiceKind::Tunnel => app
            .cfg
            .profiles
            .get(&profile)
            .map(|p| (p.ssh_host.clone(), p.effective_tunnel_ports())),
        ServiceKind::Watchdog => None,
    };
    let res = if install {
        install_service(&profile, &cfg_path, system_scope, kind, probe, false)
    } else {
        uninstall_service(&profile, system_scope, kind)
    };
    let label = match kind {
        ServiceKind::Tunnel => format!("perfil '{profile}'"),
        ServiceKind::Agent => "agente".to_string(),
        ServiceKind::Watchdog => format!("watchdog '{profile}'"),
    };
    match res {
        Ok(()) => {
            let verb = if install { "instalado" } else { "desinstalado" };
            let msg = format!("Servicio {label} {verb} correctamente.");
            app.set_toast(msg.clone(), Color::Green);
            app.push_app_log(msg);
        }
        Err(e) => {
            app.modal = Some(ModalKind::Error {
                title: "Error gestionando servicio".to_string(),
                body: sanitize_text(&e.to_string()),
            });
        }
    }
}

fn spawn_local_diag_task(app: &mut AppState, profile_name: String) {
    if app.busy_label.is_some() {
        return;
    }
    app.busy_label = Some(format!("Capturando snapshot diag '{profile_name}'..."));
    let cfg_path = app.config_path.clone();
    let cfg = app.cfg.clone();
    let tx = app.tx.clone();
    tokio::spawn(async move {
        match collect_diag_snapshot(&cfg_path, &cfg, &profile_name, "manual", None).await {
            Ok(snap) => {
                let _ = tx.send(TuiEvent::ShowDiag {
                    title: format!(" Snapshot Diag Local: {profile_name} "),
                    snapshot: Box::new(snap),
                    remote_endpoint: None,
                });
            }
            Err(e) => {
                let _ = tx.send(TuiEvent::OpFinished {
                    ok_msg: None,
                    err_msg: Some(format!("{e:#}")),
                    refresh: false,
                });
            }
        }
    });
}

fn spawn_remote_doctor_task(
    app: &mut AppState,
    endpoint_name: String,
    profile_hint: Option<String>,
) {
    if app.busy_label.is_some() {
        return;
    }
    let target = match resolve_remote_target(&app.cfg, Some(&endpoint_name), profile_hint.as_deref()) {
        Ok(t) => t,
        Err(e) => {
            app.modal = Some(ModalKind::Error {
                title: "Endpoint inválido".to_string(),
                body: sanitize_text(&e.to_string()),
            });
            return;
        }
    };
    app.busy_label = Some(format!("Doctor remoto -> '{endpoint_name}'..."));
    let tx = app.tx.clone();
    tokio::spawn(async move {
        match call_remote_rpc(
            &target,
            "doctor",
            serde_json::json!({"profile": profile_hint}),
        )
        .await
        {
            Ok(val) => match serde_json::from_value::<DoctorReport>(val) {
                Ok(rep) => {
                    let lines = format_doctor_lines(&rep);
                    let _ = tx.send(TuiEvent::ShowDoctor {
                        title: format!(" Doctor Remoto ({endpoint_name}): {} ", rep.profile),
                        lines,
                    });
                }
                Err(e) => {
                    let _ = tx.send(TuiEvent::OpFinished {
                        ok_msg: None,
                        err_msg: Some(format!("Respuesta doctor inválida: {e}")),
                        refresh: false,
                    });
                }
            },
            Err(e) => {
                let _ = tx.send(TuiEvent::OpFinished {
                    ok_msg: None,
                    err_msg: Some(format!("{e:#}")),
                    refresh: false,
                });
            }
        }
    });
}

fn spawn_remote_diag_task(
    app: &mut AppState,
    endpoint_name: String,
    profile_hint: Option<String>,
) {
    if app.busy_label.is_some() {
        return;
    }
    let target = match resolve_remote_target(&app.cfg, Some(&endpoint_name), profile_hint.as_deref()) {
        Ok(t) => t,
        Err(e) => {
            app.modal = Some(ModalKind::Error {
                title: "Endpoint inválido".to_string(),
                body: sanitize_text(&e.to_string()),
            });
            return;
        }
    };
    app.busy_label = Some(format!("Diag remoto -> '{endpoint_name}'..."));
    let tx = app.tx.clone();
    tokio::spawn(async move {
        match call_remote_rpc(
            &target,
            "diag",
            serde_json::json!({"profile": profile_hint, "latest": true, "collect": false}),
        )
        .await
        {
            Ok(val) => match serde_json::from_value::<DiagSnapshot>(val) {
                Ok(snap) => {
                    let _ = tx.send(TuiEvent::ShowDiag {
                        title: format!(" Diag Remoto ({endpoint_name}): {} ", snap.profile),
                        snapshot: Box::new(snap),
                        remote_endpoint: Some(endpoint_name),
                    });
                }
                Err(e) => {
                    let _ = tx.send(TuiEvent::OpFinished {
                        ok_msg: None,
                        err_msg: Some(format!("Snapshot remoto inválido: {e}")),
                        refresh: false,
                    });
                }
            },
            Err(e) => {
                let _ = tx.send(TuiEvent::OpFinished {
                    ok_msg: None,
                    err_msg: Some(format!("{e:#}")),
                    refresh: false,
                });
            }
        }
    });
}

fn spawn_remote_diag_pull_task(
    app: &mut AppState,
    endpoint_name: String,
    profile_hint: Option<String>,
) {
    if app.busy_label.is_some() {
        return;
    }
    let target = match resolve_remote_target(&app.cfg, Some(&endpoint_name), profile_hint.as_deref()) {
        Ok(t) => t,
        Err(e) => {
            app.modal = Some(ModalKind::Error {
                title: "Endpoint inválido".to_string(),
                body: sanitize_text(&e.to_string()),
            });
            return;
        }
    };
    app.busy_label = Some(format!("Descargando diag_pull de '{endpoint_name}'..."));
    let tx = app.tx.clone();
    tokio::spawn(async move {
        match call_remote_rpc(
            &target,
            "diag_pull",
            serde_json::json!({"profile": profile_hint}),
        )
        .await
        {
            Ok(res) => {
                let res_op = (|| -> Result<String> {
                    let b64 = res
                        .get("archive_b64")
                        .and_then(Value::as_str)
                        .ok_or_else(|| anyhow::anyhow!("Respuesta sin archive_b64"))?;
                    let raw = BASE64.decode(b64)?;
                    let out_dir = PathBuf::from(format!("diag-{endpoint_name}"));
                    std::fs::create_dir_all(&out_dir)?;
                    let path = out_dir.join("diag-remote.tar.gz");
                    std::fs::write(&path, &raw)?;
                    let imp = import_diag_bundle(&path)?;
                    Ok(format!(
                        "Diag remoto guardado en {} (checksums OK: {})",
                        path.display(),
                        imp.verified_checksums
                    ))
                })();
                match res_op {
                    Ok(msg) => {
                        let _ = tx.send(TuiEvent::OpFinished {
                            ok_msg: Some(msg),
                            err_msg: None,
                            refresh: false,
                        });
                    }
                    Err(e) => {
                        let _ = tx.send(TuiEvent::OpFinished {
                            ok_msg: None,
                            err_msg: Some(format!("{e:#}")),
                            refresh: false,
                        });
                    }
                }
            }
            Err(e) => {
                let _ = tx.send(TuiEvent::OpFinished {
                    ok_msg: None,
                    err_msg: Some(format!("{e:#}")),
                    refresh: false,
                });
            }
        }
    });
}

fn spawn_remote_network_viewer(app: &mut AppState, endpoint_name: String) {
    if app.busy_label.is_some() {
        return;
    }
    let profile_hint = app.selected_profile_name().map(str::to_string);
    let target = match resolve_remote_target(&app.cfg, Some(&endpoint_name), profile_hint.as_deref()) {
        Ok(t) => t,
        Err(e) => {
            app.modal = Some(ModalKind::Error {
                title: "Endpoint inválido".to_string(),
                body: sanitize_text(&e.to_string()),
            });
            return;
        }
    };
    app.busy_label = Some(format!("Consultando red remota '{endpoint_name}'..."));
    let tx = app.tx.clone();
    tokio::spawn(async move {
        match call_remote_rpc(&target, "network", serde_json::json!({})).await {
            Ok(val) => {
                let pretty = serde_json::to_string_pretty(&val).unwrap_or_default();
                let lines = pretty.lines().map(sanitize_text).collect();
                let _ = tx.send(TuiEvent::ShowViewer {
                    title: format!(" Red remota: {endpoint_name} "),
                    profile_name: None,
                    lines,
                });
            }
            Err(e) => {
                let _ = tx.send(TuiEvent::OpFinished {
                    ok_msg: None,
                    err_msg: Some(format!("{e:#}")),
                    refresh: false,
                });
            }
        }
    });
}

fn spawn_session_start_task(app: &mut AppState, profile_name: String) {
    if app.busy_label.is_some() {
        return;
    }
    app.busy_label = Some(format!("Iniciando sesión '{profile_name}'..."));
    let cfg_path = app.config_path.clone();
    let cfg = app.cfg.clone();
    let tx = app.tx.clone();
    tokio::spawn(async move {
        match session_start(&cfg_path, &cfg, &profile_name, false, None).await {
            Ok(summary) => {
                let code = summary
                    .health
                    .http_status
                    .map(|c| format!("HTTP {c} ({}ms)", summary.health.latency_ms))
                    .unwrap_or_else(|| "sin respuesta HTTP".to_string());
                let _ = tx.send(TuiEvent::OpFinished {
                    ok_msg: Some(format!(
                        "Sesión '{profile_name}' lista (PID {}, {code}).",
                        summary.supervisor_pid
                    )),
                    err_msg: None,
                    refresh: true,
                });
            }
            Err(e) => {
                let _ = tx.send(TuiEvent::OpFinished {
                    ok_msg: None,
                    err_msg: Some(format!("{e:#}")),
                    refresh: true,
                });
            }
        }
    });
}

fn spawn_update_dns_task(app: &mut AppState, profile_name: String) {
    if app.busy_label.is_some() {
        return;
    }
    let Some(cloud_cfg) = app.cfg.cloud.clone() else {
        app.modal = Some(ModalKind::Error {
            title: "Cloud no configurado".to_string(),
            body: "Agrega [cloud] en tether.toml para actualizar DuckDNS.".to_string(),
        });
        return;
    };
    let Some(profile_cfg) = app.cfg.profiles.get(&profile_name).cloned() else {
        return;
    };
    app.busy_label = Some(format!("Actualizando DuckDNS para '{profile_name}'..."));
    let tx = app.tx.clone();
    tokio::spawn(async move {
        match cloud_update_dns(&cloud_cfg, &profile_name, &profile_cfg).await {
            Ok(msg) => {
                let _ = tx.send(TuiEvent::OpFinished {
                    ok_msg: Some(msg),
                    err_msg: None,
                    refresh: true,
                });
            }
            Err(e) => {
                let _ = tx.send(TuiEvent::OpFinished {
                    ok_msg: None,
                    err_msg: Some(format!("{e:#}")),
                    refresh: true,
                });
            }
        }
    });
}

fn spawn_reap_task(app: &mut AppState, prefix: String) {
    if app.busy_label.is_some() {
        return;
    }
    let Some(cloud_cfg) = app.cfg.cloud.clone() else {
        return;
    };
    app.busy_label = Some(format!("Limpiando huérfanas con prefijo '{prefix}'..."));
    let tx = app.tx.clone();
    tokio::spawn(async move {
        let store = CloudStateStore::default_store();
        let res = match build_vultr_provider(&cloud_cfg) {
            Ok(provider) => {
                cloud_reap_with_provider(&provider, &store, Some(&prefix), false).await
            }
            Err(e) => Err(e),
        };
        match res {
            Ok(reaped) => {
                let _ = tx.send(TuiEvent::OpFinished {
                    ok_msg: Some(format!(
                        "Reap '{prefix}': {} instancia(s) huérfana(s) destruida(s).",
                        reaped.len()
                    )),
                    err_msg: None,
                    refresh: true,
                });
            }
            Err(e) => {
                let _ = tx.send(TuiEvent::OpFinished {
                    ok_msg: None,
                    err_msg: Some(format!("{e:#}")),
                    refresh: true,
                });
            }
        }
    });
}

fn spawn_remote_logs_viewer(app: &mut AppState, endpoint_name: String) {
    if app.busy_label.is_some() {
        return;
    }
    let profile_hint = app.selected_profile_name().map(str::to_string);
    let target = match resolve_remote_target(&app.cfg, Some(&endpoint_name), profile_hint.as_deref()) {
        Ok(t) => t,
        Err(e) => {
            app.modal = Some(ModalKind::Error {
                title: "Endpoint inválido".to_string(),
                body: sanitize_text(&e.to_string()),
            });
            return;
        }
    };
    app.busy_label = Some(format!("Leyendo logs remotos de '{endpoint_name}'..."));
    let tx = app.tx.clone();
    tokio::spawn(async move {
        match call_remote_rpc(&target, "logs", serde_json::json!({"tail": 80})).await {
            Ok(res) => {
                let lines: Vec<String> = res
                    .get("lines")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(sanitize_text)
                            .collect()
                    })
                    .unwrap_or_else(|| vec!["(Sin líneas de log devueltas)".to_string()]);
                let _ = tx.send(TuiEvent::ShowViewer {
                    title: format!(" Logs remotos: {endpoint_name} "),
                    profile_name: None,
                    lines,
                });
            }
            Err(e) => {
                let _ = tx.send(TuiEvent::OpFinished {
                    ok_msg: None,
                    err_msg: Some(format!("{e:#}")),
                    refresh: false,
                });
            }
        }
    });
}

/// Normalize floating-point cost for UI display (avoids `-0.0000` on empty sums or NaN).
fn sanitize_display_cost(cost: f64) -> f64 {
    if !cost.is_finite() || cost <= 0.0 {
        0.0
    } else {
        cost
    }
}

/// Compute `(last, min, avg, max)` in milliseconds from non-empty latency samples.
fn compute_latency_stats(samples: &[u64]) -> Option<(u64, u64, u64, u64)> {
    let last = *samples.last()?;
    let mut min_v = last;
    let mut max_v = last;
    let mut sum: u128 = 0;
    for &v in samples {
        min_v = min_v.min(v);
        max_v = max_v.max(v);
        sum += u128::from(v);
    }
    let avg = (sum / samples.len() as u128) as u64;
    Some((last, min_v, avg, max_v))
}

fn strip_level_prefix(s: &str) -> Option<(&'static str, &str)> {
    let trimmed = s.trim_start();
    for (kw, canonical) in [
        ("ERROR", "ERROR"),
        ("WARN", "WARN"),
        ("INFO", "INFO"),
        ("DEBUG", "DEBUG"),
        ("TRACE", "TRACE"),
    ] {
        let len = kw.len();
        if let Some(head) = trimmed.get(..len)
            && head.eq_ignore_ascii_case(kw)
        {
            let after = trimmed.get(len..).unwrap_or("");
            if after.is_empty()
                || after.starts_with(char::is_whitespace)
                || after.starts_with(':')
            {
                let body = after.trim_start_matches(':').trim_start();
                return Some((canonical, body));
            }
        }
    }
    None
}

fn extract_log_sort_key(raw: &str) -> String {
    let trimmed = raw.trim_start();
    let Some(token) = trimmed.split_whitespace().next() else {
        return String::new();
    };
    let b = token.as_bytes();
    if b.len() >= 19
        && b.get(4) == Some(&b'-')
        && b.get(7) == Some(&b'-')
        && b.get(10) == Some(&b'T')
        && b.get(13) == Some(&b':')
        && b.get(16) == Some(&b':')
        && let (Some(core), Some(tail)) = (token.get(..19), token.get(19..))
    {
        let frac = tail.trim_end_matches('Z').trim_start_matches('.');
        return format!("{core}.{frac:0<6}");
    }
    String::new()
}

fn clean_kv_value(val: &str) -> String {
    let trimmed = val.trim();
    if let Some(inner) = trimmed.strip_prefix("Some(").and_then(|s| s.strip_suffix(')')) {
        return inner.to_string();
    }
    trimmed.to_string()
}

fn parse_tracing_kv(msg: &str) -> (&str, BTreeMap<String, String>) {
    let bytes = msg.as_bytes();
    let mut positions: Vec<(usize, usize, String)> = Vec::new();
    let mut i = 0;

    while i < bytes.len() {
        if bytes[i].is_ascii_whitespace() {
            let mut k_start = i + 1;
            while k_start < bytes.len() && bytes[k_start].is_ascii_whitespace() {
                k_start += 1;
            }
            let mut k_end = k_start;
            while k_end < bytes.len()
                && (bytes[k_end].is_ascii_lowercase()
                    || bytes[k_end].is_ascii_digit()
                    || bytes[k_end] == b'_')
            {
                k_end += 1;
            }
            if k_end > k_start
                && k_end < bytes.len()
                && bytes[k_end] == b'='
                && (bytes[k_start].is_ascii_lowercase() || bytes[k_start] == b'_')
            {
                let key = msg[k_start..k_end].to_string();
                positions.push((i, k_end + 1, key));
                i = k_end + 1;
                continue;
            }
        }
        i += 1;
    }

    if positions.is_empty() {
        return (msg.trim(), BTreeMap::new());
    }

    let prefix = msg[..positions[0].0].trim();
    let mut map = BTreeMap::new();
    for idx in 0..positions.len() {
        let (_, val_start, ref key) = positions[idx];
        let val_end = positions
            .get(idx + 1)
            .map(|(ws, _, _)| *ws)
            .unwrap_or(msg.len());
        let cleaned = clean_kv_value(&msg[val_start..val_end]);
        map.insert(key.clone(), cleaned);
    }
    (prefix, map)
}

fn humanize_log_message(msg: &str) -> String {
    let (prefix, kv) = parse_tracing_kv(msg);
    if kv.is_empty() {
        return msg.trim().to_string();
    }

    let get = |k: &str| kv.get(k).map(String::as_str).unwrap_or("-");
    if prefix.starts_with("Deteniendo supervisor") {
        return format!("Deteniendo supervisor ({})", get("profile"));
    }
    if prefix.starts_with("Señal de cierre recibida") {
        return "Cerrando túnel SSH local (detención o reinicio del servicio)".to_string();
    }
    if prefix.starts_with("Túnel iniciado y bajo supervisión") {
        return format!(
            "Túnel iniciado ({} · PID {} · {} -> VPS {}:{})",
            get("profile"),
            get("pid"),
            get("local_bind"),
            get("ssh_host"),
            get("ssh_port")
        );
    }
    if prefix.starts_with("Sesión SSH autenticada") {
        return format!(
            "Sesión SSH autenticada con VPS {}:{} (modo {})",
            get("ssh_host"),
            get("ssh_port"),
            get("mode")
        );
    }
    if prefix.starts_with("Túnel local (-L) activo") {
        return format!(
            "Túnel local listo: tu PC {} -> VPS {}",
            get("local_bind"),
            get("remote_bind")
        );
    }
    if prefix.starts_with("Túnel inverso (-R) activo") {
        return format!(
            "Túnel inverso listo: destino {} -> VPS {}",
            get("local_bind"),
            get("remote_bind")
        );
    }
    if prefix.starts_with("Esperando a que el endpoint remoto") {
        return format!(
            "Esperando al equipo remoto ({} en VPS)...",
            get("remote_bind")
        );
    }
    if prefix.starts_with("Esperando backoff antes de reconectar") {
        return format!(
            "Reintentando conexión en {}s (intento #{})",
            get("delay_secs"),
            get("restarts")
        );
    }
    if prefix.starts_with("Túnel caído; programando reconexión") {
        return format!(
            "Túnel caído ({}); se reconectará solo",
            get("reason")
        );
    }
    if prefix.starts_with("Watchdog zombie:") {
        return format!(
            "{} ({})",
            prefix.trim_end_matches(';'),
            get("profile")
        );
    }

    let details: Vec<String> = kv.iter().map(|(k, v)| format!("{k}={v}")).collect();
    if prefix.is_empty() {
        details.join(" · ")
    } else {
        format!("{prefix} ({})", details.join(" · "))
    }
}

/// Normalize raw file or in-memory log lines into `(HH:MM:SS, level, clean_message)`.
fn format_log_line_for_tui(raw: &str) -> (Option<String>, &'static str, String) {
    let clean = sanitize_text(raw);
    let trimmed = clean.trim();
    let mut ts: Option<String> = None;
    let mut rest = trimmed;

    if rest.starts_with('[')
        && rest.len() >= 10
        && rest.as_bytes().get(9) == Some(&b']')
        && rest.as_bytes().get(3) == Some(&b':')
        && rest.as_bytes().get(6) == Some(&b':')
        && let (Some(time_slice), Some(after)) = (rest.get(1..9), rest.get(10..))
    {
        ts = Some(time_slice.to_string());
        rest = after.trim_start();
    } else if let Some(split_idx) = rest.find(char::is_whitespace)
        && let (Some(token), Some(after)) = (rest.get(..split_idx), rest.get(split_idx..))
    {
        let b = token.as_bytes();
        if b.len() >= 19
            && b.get(4) == Some(&b'-')
            && b.get(7) == Some(&b'-')
            && b.get(10) == Some(&b'T')
            && b.get(13) == Some(&b':')
            && b.get(16) == Some(&b':')
            && let Some(time_slice) = token.get(11..19)
        {
            ts = Some(time_slice.to_string());
            rest = after.trim_start();
        }
    }

    let mut level = "INFO";
    if let Some((lvl, body)) = strip_level_prefix(rest) {
        level = lvl;
        rest = body;
    }
    if level == "INFO"
        && let Some((inner_lvl, body)) = strip_level_prefix(rest)
        && matches!(inner_lvl, "ERROR" | "WARN")
    {
        level = inner_lvl;
        rest = body;
    }

    (ts, level, humanize_log_message(rest.trim()))
}

/// Build a beginner-friendly Spanish status sentence for manual-VPS profiles.
fn build_link_diagnosis(
    profile: &ProfileView,
    remote_status: Option<&RemoteEndpointStatus>,
) -> (String, Color) {
    let st = &profile.runtime;
    let port = st.active_tunnel_port.unwrap_or(st.ssh_port);
    match st.state {
        TunnelState::Stopped => {
            let hint = if profile.config.mode == TunnelMode::Local {
                "Pulsa 'a' (attach) o 's' (start) para conectarlo."
            } else {
                "Pulsa 's' (start) para iniciar el túnel inverso."
            };
            (format!("Túnel detenido. {hint}"), Color::DarkGray)
        }
        TunnelState::Reconnecting => (
            format!(
                "Reconectando automáticamente hacia {}:{} (intentos: {}).",
                st.ssh_host, port, st.restart_count
            ),
            Color::Yellow,
        ),
        TunnelState::Running => {
            if let Some(h) = &st.last_health {
                if h.reachable && h.http_status.is_some_and(|c| (200..400).contains(&c)) {
                    let code = h.http_status.unwrap_or(200);
                    return (
                        format!(
                            "Enlace operativo: destino web accesible (HTTP {code}, {} ms).",
                            h.latency_ms
                        ),
                        Color::Green,
                    );
                }
                if profile.config.mode == TunnelMode::Local {
                    if let Some(ep) = profile.config.remote_agent.as_deref()
                        && remote_status.is_some_and(|r| !r.connected)
                    {
                        return (
                            format!(
                                "Salto local al VPS activo, pero el equipo remoto '{ep}' está desconectado (sin exponer {}).",
                                profile.config.remote_bind
                            ),
                            Color::Yellow,
                        );
                    }
                    return (
                        format!(
                            "Salto local al VPS activo, pero {} aún no responde (revisa que el equipo remoto empuje el túnel).",
                            profile.config.remote_bind
                        ),
                        Color::Yellow,
                    );
                }
                return (
                    format!(
                        "Túnel inverso conectado al VPS, pero la sonda HTTP interna falló (verifica {}).",
                        profile.config.local_bind
                    ),
                    Color::Yellow,
                );
            }
            (
                "Túnel activo; esperando primera sonda HTTP (pulsa 'h' para probar ahora)."
                    .to_string(),
                Color::Cyan,
            )
        }
    }
}

fn draw_ui(frame: &mut ratatui::Frame, app: &mut AppState) {
    let root = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Min(14),
            Constraint::Length(8),
            Constraint::Length(1),
        ])
        .split(frame.area());

    draw_top_bar(frame, app, root[0]);

    let left_width = if root[1].width >= 115 { 34 } else { 29 };
    let main_cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Length(left_width), Constraint::Min(45)])
        .split(root[1]);

    let left_rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Percentage(55), Constraint::Percentage(45)])
        .split(main_cols[0]);

    draw_profiles_panel(frame, app, left_rows[0]);
    draw_endpoints_panel(frame, app, left_rows[1]);

    let right_rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(8),
            Constraint::Min(6),
            Constraint::Length(4),
        ])
        .split(main_cols[1]);

    draw_cloud_panel(frame, app, right_rows[0]);
    draw_tunnels_panel(frame, app, right_rows[1]);
    draw_latency_sparkline(frame, app, right_rows[2]);

    draw_logs_panel(frame, app, root[2]);
    draw_bottom_bar(frame, app, root[3]);

    if app.modal.is_some() {
        draw_modal(frame, app);
    }
}

fn panel_block(title: impl Into<String>, focused: bool) -> Block<'static> {
    let raw = title.into();
    let trimmed = raw.trim();
    let title_span = if focused {
        Span::styled(
            format!(" ▶ {trimmed} "),
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        )
    } else {
        Span::styled(format!(" {trimmed} "), Style::default().fg(Color::Gray))
    };
    Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(panel_border_style(focused))
        .title(title_span)
}

fn panel_border_style(focused: bool) -> Style {
    if focused {
        Style::default().fg(Color::Cyan)
    } else {
        Style::default().fg(Color::DarkGray)
    }
}

fn draw_top_bar(frame: &mut ratatui::Frame, app: &mut AppState, area: Rect) {
    let now = Utc::now();
    let utc_str = now.format("%Y-%m-%d %H:%M:%S UTC").to_string();
    let total_cost = sanitize_display_cost(app.total_estimated_cost_usd());
    let has_cloud = app.profiles.iter().any(|p| p.cloud.is_some());

    let (active_name, middle_summary, health_label, health_color) = match app.selected_profile() {
        Some(p) => {
            let middle = if has_cloud {
                let ttl = p
                    .cloud
                    .as_ref()
                    .map(|c| c.format_ttl_remaining(now))
                    .unwrap_or_else(|| p.config.lifecycle_mode_label().to_string());
                format!("Costo: ${total_cost:.4} | TTL: {ttl}")
            } else {
                let life = if p.config.is_ephemeral() {
                    "efím."
                } else {
                    "pers."
                };
                let port = p.runtime.active_tunnel_port.unwrap_or(p.config.ssh_port);
                format!("VPS: {}:{} ({life})", p.config.ssh_host, port)
            };
            let (hl, hc) = match &p.runtime.last_health {
                Some(h)
                    if h.reachable && h.http_status.is_some_and(|c| (200..400).contains(&c)) =>
                {
                    (format!("OK {}", h.http_status.unwrap_or(200)), Color::Green)
                }
                Some(h) if h.reachable => {
                    (format!("WARN {}", h.http_status.unwrap_or(0)), Color::Yellow)
                }
                Some(_) => ("SIN RESPUESTA".to_string(), Color::Red),
                None => ("SIN SONDA".to_string(), Color::DarkGray),
            };
            (p.name.as_str(), middle, hl, hc)
        }
        None => (
            "-",
            "Sin perfiles".to_string(),
            "-".to_string(),
            Color::DarkGray,
        ),
    };

    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Min(40), Constraint::Length(38)])
        .split(area);

    let line = Line::from(vec![
        Span::styled(
            concat!(" tetherctl v", env!("CARGO_PKG_VERSION"), " "),
            Style::default()
                .fg(Color::Black)
                .bg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled("  Perfil: ", Style::default().fg(Color::DarkGray)),
        Span::styled(
            active_name,
            Style::default()
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(format!(" · {utc_str} · "), Style::default().fg(Color::Gray)),
        Span::styled(middle_summary, Style::default().fg(Color::Gray)),
        Span::styled(" · Salud: ", Style::default().fg(Color::DarkGray)),
        Span::styled(
            format!(" {health_label} "),
            Style::default()
                .fg(Color::Black)
                .bg(health_color)
                .add_modifier(Modifier::BOLD),
        ),
    ]);
    let bar = Paragraph::new(line).block(
        Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(Color::DarkGray)),
    );
    frame.render_widget(bar, cols[0]);

    let spinner_block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(if app.busy_label.is_some() {
            Color::Yellow
        } else {
            Color::DarkGray
        }));
    let inner = spinner_block.inner(cols[1]);
    frame.render_widget(spinner_block, cols[1]);

    if let Some(label) = &app.busy_label {
        let throbber = Throbber::default()
            .label(label.as_str())
            .style(Style::default().fg(Color::Yellow))
            .throbber_style(
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            )
            .throbber_set(CLOCK)
            .use_type(WhichUse::Spin);
        frame.render_stateful_widget(throbber, inner, &mut app.throbber_state);
    } else if let Some((msg, color, at)) = &app.toast
        && at.elapsed() < Duration::from_secs(5)
    {
        frame.render_widget(
            Paragraph::new(msg.as_str()).style(Style::default().fg(*color)),
            inner,
        );
    } else {
        let eps = list_configured_endpoints(&app.cfg);
        let (ctrl_txt, ctrl_color) = match &app.agent_state {
            Some(a) if a.connected => ("Canal ctrl: OK".to_string(), Color::Green),
            Some(_) => ("Canal ctrl: CAIDO".to_string(), Color::Red),
            None if !eps.is_empty() => {
                let total = eps.len();
                let known = eps
                    .iter()
                    .filter(|e| app.remote_statuses.contains_key(&e.name))
                    .count();
                let ok = eps
                    .iter()
                    .filter(|e| {
                        app.remote_statuses
                            .get(&e.name)
                            .is_some_and(|st| st.connected)
                    })
                    .count();
                if known == 0 {
                    ("Controlador · sondeando...".to_string(), Color::Yellow)
                } else if ok == total {
                    (format!("Controlador · {ok}/{total} OK"), Color::Green)
                } else if ok > 0 {
                    (format!("Controlador · {ok}/{total} OK"), Color::Yellow)
                } else {
                    (format!("Controlador · 0/{total} OK"), Color::Red)
                }
            }
            None => ("Modo local".to_string(), Color::DarkGray),
        };
        frame.render_widget(
            Paragraph::new(format!(" {ctrl_txt} · {}s", app.refresh_secs))
                .style(Style::default().fg(ctrl_color)),
            inner,
        );
    }
}

fn draw_profiles_panel(frame: &mut ratatui::Frame, app: &mut AppState, area: Rect) {
    let items: Vec<ListItem> = app
        .profiles
        .iter()
        .map(|p| {
            let (tag, color) = match p.runtime.state {
                TunnelState::Running => ("RUN", Color::Green),
                TunnelState::Reconnecting => ("REC", Color::Yellow),
                TunnelState::Stopped => ("OFF", Color::DarkGray),
            };
            let mode_short = match p.config.mode {
                TunnelMode::Local => "Local",
                TunnelMode::Reverse => "Inv",
            };
            let life_short = if p.config.is_ephemeral() {
                "Efím"
            } else {
                "Pers"
            };
            ListItem::new(Line::from(vec![
                Span::styled(
                    format!("[{tag}] "),
                    Style::default().fg(color).add_modifier(Modifier::BOLD),
                ),
                Span::styled(format!("{} ", p.name), Style::default().fg(Color::White)),
                Span::styled(
                    format!("({mode_short}·{life_short})"),
                    Style::default().fg(Color::DarkGray),
                ),
            ]))
        })
        .collect();

    let list = List::new(items)
        .block(panel_block(" Perfiles ", app.focus == FocusPanel::Profiles))
        .highlight_style(
            Style::default()
                .bg(Color::Rgb(36, 44, 58))
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        );

    frame.render_stateful_widget(list, area, &mut app.list_state);
}

fn draw_endpoints_panel(frame: &mut ratatui::Frame, app: &mut AppState, area: Rect) {
    let mut items = Vec::new();
    let local_tag = match &app.agent_state {
        Some(a) if a.connected => ("[CTRL-OK]", Color::Green),
        Some(_) => ("[CTRL-ERR]", Color::Red),
        None => ("[LOCAL]", Color::Cyan),
    };
    items.push(ListItem::new(Line::from(vec![
        Span::styled(
            format!("{} ", local_tag.0),
            Style::default().fg(local_tag.1).add_modifier(Modifier::BOLD),
        ),
        Span::styled("Este equipo", Style::default().fg(Color::White)),
    ])));

    for ep in list_configured_endpoints(&app.cfg) {
        let line = match app.remote_statuses.get(&ep.name) {
            Some(st) if st.connected => Line::from(vec![
                Span::styled(
                    "[OK] ",
                    Style::default().fg(Color::Green).add_modifier(Modifier::BOLD),
                ),
                Span::styled(ep.name.clone(), Style::default().fg(Color::White)),
                Span::styled(
                    format!(" · {} · {}", st.http_status, st.uptime),
                    Style::default().fg(Color::DarkGray),
                ),
            ]),
            Some(_) => Line::from(vec![
                Span::styled(
                    "[CAIDO] ",
                    Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
                ),
                Span::styled(ep.name.clone(), Style::default().fg(Color::White)),
                Span::styled(
                    format!(" · :{}", ep.control_port),
                    Style::default().fg(Color::DarkGray),
                ),
            ]),
            None => Line::from(vec![
                Span::styled("[...] ", Style::default().fg(Color::Yellow)),
                Span::styled(ep.name.clone(), Style::default().fg(Color::White)),
                Span::styled(" · consultando", Style::default().fg(Color::DarkGray)),
            ]),
        };
        items.push(ListItem::new(line));
    }

    let list = List::new(items)
        .block(panel_block(" Endpoints ", app.focus == FocusPanel::Endpoints))
        .highlight_style(
            Style::default()
                .bg(Color::Rgb(36, 44, 58))
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        );

    frame.render_stateful_widget(list, area, &mut app.endpoint_list_state);
}

fn draw_cloud_panel(frame: &mut ratatui::Frame, app: &AppState, area: Rect) {
    let now = Utc::now();
    let selected = app.selected_profile();
    let is_cloud = selected.is_some_and(|p| p.cloud.is_some());
    let title = if is_cloud {
        " Instancia Cloud / Costo y TTL "
    } else {
        " Estado del Enlace y VPS "
    };
    let block = panel_block(title, app.focus == FocusPanel::Cloud);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    match selected {
        Some(p) => {
            if let Some(c) = &p.cloud {
                let split = Layout::default()
                    .direction(Direction::Vertical)
                    .constraints([Constraint::Min(4), Constraint::Length(1)])
                    .split(inner);

                let cost = sanitize_display_cost(c.estimated_cost_usd(now));
                let ttl_pct = if c.ttl_hours > 0 {
                    let total = (c.ttl_hours as f64) * 3600.0;
                    let used = c.uptime_secs(now) as f64;
                    (used / total).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let cost_pct = c
                    .max_cost_usd
                    .filter(|&cap| cap > 0.0)
                    .map(|cap| (cost / cap).clamp(0.0, 1.0))
                    .unwrap_or(0.0);
                let pct = ttl_pct.max(cost_pct);
                let color = if pct >= 0.90 {
                    Color::Red
                } else if pct >= 0.75 {
                    Color::Yellow
                } else {
                    Color::Green
                };
                let cap_txt = c
                    .max_cost_usd
                    .map(|m| format!(" / max ${m:.2}"))
                    .unwrap_or_default();
                let g_label = format!(
                    "Costo ${cost:.4}{cap_txt} | TTL {} ({:.0}%)",
                    c.format_ttl_remaining(now),
                    pct * 100.0
                );
                let tags_part = if c.tags.is_empty() {
                    String::new()
                } else {
                    format!(" | Tags: {}", c.tags.join(","))
                };
                let txt = vec![
                    Line::from(format!(
                        "ID: {} | IP: {} | Región: {} | Plan: {} | Puerto: {}",
                        c.instance_id, c.ip, c.region, c.plan, c.tunnel_port
                    )),
                    Line::from(format!(
                        "Estado: {} | Uptime: {} | Tarifa: ${:.4}/h | Modo: {}{tags_part}",
                        c.status,
                        format_duration(c.uptime_secs(now)),
                        c.hourly_rate_usd,
                        if c.is_persistent() {
                            "persistente"
                        } else {
                            "efímero"
                        }
                    )),
                    Line::from(Span::styled(
                        BILLING_WARNING,
                        Style::default().fg(Color::Yellow),
                    )),
                ];
                frame.render_widget(Paragraph::new(txt).wrap(Wrap { trim: true }), split[0]);
                let gauge = Gauge::default()
                    .ratio(pct)
                    .label(g_label)
                    .gauge_style(Style::default().fg(color).bg(Color::Black));
                frame.render_widget(gauge, split[1]);
            } else {
                let remote_st = p
                    .config
                    .remote_agent
                    .as_deref()
                    .and_then(|name| app.remote_statuses.get(name));
                let port = p.runtime.active_tunnel_port.unwrap_or(p.config.ssh_port);
                let vps_color = match p.runtime.state {
                    TunnelState::Running => Color::Green,
                    TunnelState::Reconnecting => Color::Yellow,
                    TunnelState::Stopped => Color::DarkGray,
                };

                let route_line = match p.config.mode {
                    TunnelMode::Local => {
                        let (tail_label, tail_color) = match p.config.remote_agent.as_deref() {
                            Some(ep) => match remote_st {
                                Some(st) if st.connected => {
                                    (format!("[Remoto: {ep} OK]"), Color::Green)
                                }
                                Some(_) => (format!("[Remoto: {ep} CAIDO]"), Color::Red),
                                None => (format!("[Remoto: {ep} ...]"), Color::Yellow),
                            },
                            None => (format!("[VPS {}]", p.config.remote_bind), vps_color),
                        };
                        Line::from(vec![
                            Span::styled("Ruta: ", Style::default().fg(Color::DarkGray)),
                            Span::styled(
                                format!("[Tu PC {}]", p.config.local_bind),
                                Style::default()
                                    .fg(Color::Cyan)
                                    .add_modifier(Modifier::BOLD),
                            ),
                            Span::styled(" ──► ", Style::default().fg(Color::DarkGray)),
                            Span::styled(
                                format!("[VPS {}:{}]", p.config.ssh_host, port),
                                Style::default().fg(vps_color).add_modifier(Modifier::BOLD),
                            ),
                            Span::styled(" ──► ", Style::default().fg(Color::DarkGray)),
                            Span::styled(
                                tail_label,
                                Style::default().fg(tail_color).add_modifier(Modifier::BOLD),
                            ),
                        ])
                    }
                    TunnelMode::Reverse => Line::from(vec![
                        Span::styled("Ruta: ", Style::default().fg(Color::DarkGray)),
                        Span::styled(
                            format!("[Destino {}]", p.config.local_bind),
                            Style::default()
                                .fg(Color::Cyan)
                                .add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(" ──► ", Style::default().fg(Color::DarkGray)),
                        Span::styled(
                            "[Este equipo]",
                            Style::default()
                                .fg(Color::White)
                                .add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(" ──► ", Style::default().fg(Color::DarkGray)),
                        Span::styled(
                            format!(
                                "[VPS {}:{} ({})]",
                                p.config.ssh_host, port, p.config.remote_bind
                            ),
                            Style::default().fg(vps_color).add_modifier(Modifier::BOLD),
                        ),
                    ]),
                };

                let (diag_msg, diag_color) = build_link_diagnosis(p, remote_st);
                let diag_line = Line::from(vec![
                    Span::styled("Estado: ", Style::default().fg(Color::DarkGray)),
                    Span::styled(diag_msg, Style::default().fg(diag_color)),
                ]);

                let remote_detail = match remote_st {
                    Some(st) if st.connected => {
                        let pid_txt = st
                            .pid
                            .map(|v| v.to_string())
                            .unwrap_or_else(|| "-".to_string());
                        format!(" · Remoto: {} (PID {pid_txt})", st.state_label)
                    }
                    _ => String::new(),
                };
                let meta_line = Line::from(vec![
                    Span::styled("Web: ", Style::default().fg(Color::DarkGray)),
                    Span::styled(p.config.effective_health_url(), Style::default().fg(Color::Gray)),
                    Span::styled(
                        format!(
                            "  ·  VPS manual ({}){remote_detail}",
                            p.config.lifecycle_mode_label()
                        ),
                        Style::default().fg(Color::DarkGray),
                    ),
                ]);

                let hint_line = Line::from(vec![
                    Span::styled("Acciones: ", Style::default().fg(Color::DarkGray)),
                    Span::styled("[h]", Style::default().fg(Color::Cyan)),
                    Span::styled(" Probar web · ", Style::default().fg(Color::DarkGray)),
                    Span::styled("[D]", Style::default().fg(Color::Cyan)),
                    Span::styled(" Doctor · ", Style::default().fg(Color::DarkGray)),
                    Span::styled("[g]", Style::default().fg(Color::Cyan)),
                    Span::styled(" Diagnóstico · ", Style::default().fg(Color::DarkGray)),
                    Span::styled("[e]", Style::default().fg(Color::Cyan)),
                    Span::styled(" Editar · ", Style::default().fg(Color::DarkGray)),
                    Span::styled("[c]", Style::default().fg(Color::Cyan)),
                    Span::styled(" Crear VPS Vultr", Style::default().fg(Color::DarkGray)),
                ]);

                frame.render_widget(
                    Paragraph::new(vec![route_line, diag_line, meta_line, hint_line])
                        .wrap(Wrap { trim: true }),
                    inner,
                );
            }
        }
        None => {
            frame.render_widget(
                Paragraph::new("No hay perfiles cargados. Pulsa 'n' para crear uno."),
                inner,
            );
        }
    }
}

fn draw_tunnels_panel(frame: &mut ratatui::Frame, app: &AppState, area: Rect) {
    let now = Utc::now();
    let header = Row::new([
        "PERFIL", "MODO", "LOCAL", "REMOTO", "SSH", "PID", "ESTADO", "CHECK", "HTTP", "ACTIVO",
    ])
    .style(Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD));

    let rows = app.profiles.iter().map(|p| {
        let st = &p.runtime;
        let port = st
            .active_tunnel_port
            .unwrap_or(st.ssh_port)
            .to_string();
        let pid = st
            .tunnel_pid
            .or(st.supervisor_pid)
            .map(|v| v.to_string())
            .unwrap_or_else(|| "-".to_string());
        let uptime = st
            .uptime_secs(now)
            .map(format_duration)
            .unwrap_or_else(|| "-".to_string());
        let (state_txt, state_style) = match st.state {
            TunnelState::Running => (
                "activo",
                Style::default().fg(Color::Green).add_modifier(Modifier::BOLD),
            ),
            TunnelState::Reconnecting => (
                "reconect.",
                Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD),
            ),
            TunnelState::Stopped => ("detenido", Style::default().fg(Color::Red)),
        };
        let (lh, hs, hstyle) = match &st.last_health {
            Some(h) => {
                let ts = h.checked_at.format("%H:%M:%S").to_string();
                match h.http_status {
                    Some(c) if (200..400).contains(&c) => (
                        ts,
                        format!("{c} ({}ms)", h.latency_ms),
                        Style::default().fg(Color::Green),
                    ),
                    Some(c) => (
                        ts,
                        format!("{c} ({}ms)", h.latency_ms),
                        Style::default().fg(Color::Yellow),
                    ),
                    None => (ts, "ERR".to_string(), Style::default().fg(Color::Red)),
                }
            }
            None => ("-".to_string(), "-".to_string(), Style::default().fg(Color::DarkGray)),
        };

        let row_style = if app.selected_profile_name() == Some(st.profile.as_str()) {
            Style::default().bg(Color::Rgb(32, 38, 48))
        } else {
            Style::default()
        };

        Row::new(vec![
            Cell::from(st.profile.clone()),
            Cell::from(st.mode.to_string()),
            Cell::from(st.local_bind.clone()),
            Cell::from(st.remote_bind.clone()),
            Cell::from(port),
            Cell::from(pid),
            Cell::from(state_txt).style(state_style),
            Cell::from(lh),
            Cell::from(hs).style(hstyle),
            Cell::from(uptime),
        ])
        .style(row_style)
    });

    let table = Table::new(
        rows,
        [
            Constraint::Length(14),
            Constraint::Length(8),
            Constraint::Length(16),
            Constraint::Length(16),
            Constraint::Length(6),
            Constraint::Length(7),
            Constraint::Length(11),
            Constraint::Length(9),
            Constraint::Length(12),
            Constraint::Min(9),
        ],
    )
    .header(header)
    .block(panel_block(" Túneles SSH ", app.focus == FocusPanel::Tunnels));

    frame.render_widget(table, area);
}

fn draw_latency_sparkline(frame: &mut ratatui::Frame, app: &AppState, area: Rect) {
    let selected = app.selected_profile();
    let data: Vec<u64> = selected
        .map(|p| p.runtime.latency_history.clone())
        .unwrap_or_default();
    let latest_ok = selected
        .and_then(|p| p.runtime.last_health.as_ref())
        .is_some_and(|h| h.reachable && h.http_status.is_some_and(|c| (200..400).contains(&c)));

    let (title, spark_color) = match compute_latency_stats(&data) {
        Some((last, min_v, avg, max_v)) if latest_ok => (
            format!(
                " Latencia HTTP ({} checks · actual: {last}ms · mín {min_v} · prom {avg} · máx {max_v}) ",
                data.len()
            ),
            Color::Cyan,
        ),
        Some((last, _min_v, avg, _max_v)) => (
            format!(
                " Latencia HTTP ({} checks · actual: SIN RESPUESTA · último OK: {last}ms · prom {avg}ms) ",
                data.len()
            ),
            Color::Yellow,
        ),
        None => (
            " Latencia HTTP (sin mediciones aún — pulsa 'h' para probar) ".to_string(),
            Color::DarkGray,
        ),
    };

    let spark = Sparkline::default()
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(Color::DarkGray))
                .title(title),
        )
        .data(&data)
        .style(Style::default().fg(spark_color));
    frame.render_widget(spark, area);
}

fn compute_log_window(
    total: usize,
    viewport_height: usize,
    follow: bool,
    paused_top: usize,
) -> (usize, usize, bool) {
    let vh = viewport_height.max(1);
    let max_top = total.saturating_sub(vh);
    if follow || paused_top >= max_top {
        (max_top, total, true)
    } else {
        (paused_top, (paused_top + vh).min(total), false)
    }
}

fn apply_log_scroll_up(
    total: usize,
    viewport_height: usize,
    follow: bool,
    paused_top: usize,
    step: usize,
) -> (bool, usize) {
    let vh = viewport_height.max(1);
    let max_top = total.saturating_sub(vh);
    if max_top == 0 {
        return (true, 0);
    }
    let cur_top = if follow {
        max_top
    } else {
        paused_top.min(max_top)
    };
    (false, cur_top.saturating_sub(step))
}

fn apply_log_scroll_down(
    total: usize,
    viewport_height: usize,
    follow: bool,
    paused_top: usize,
    step: usize,
) -> (bool, usize) {
    let vh = viewport_height.max(1);
    let max_top = total.saturating_sub(vh);
    if follow {
        return (true, max_top);
    }
    let next_top = paused_top.saturating_add(step);
    if next_top >= max_top {
        (true, max_top)
    } else {
        (false, next_top)
    }
}

fn draw_logs_panel(frame: &mut ratatui::Frame, app: &mut AppState, area: Rect) {
    let logs = app.visible_logs();
    let inner_height = (area.height.saturating_sub(2) as usize).max(1);
    app.log_viewport_height = inner_height;
    let (start, end, is_following) =
        compute_log_window(logs.len(), inner_height, app.log_follow, app.log_scroll);
    app.log_follow = is_following;
    if !is_following {
        app.log_scroll = start;
    }

    let visible_slice = &logs[start..end];
    let lines: Vec<Line> = if logs.is_empty() {
        vec![Line::from(Span::styled(
            "Sin registros para el filtro actual.",
            Style::default().fg(Color::DarkGray),
        ))]
    } else {
        visible_slice
            .iter()
            .enumerate()
            .map(|(idx, l)| {
                let is_newest = end == logs.len() && idx + 1 == visible_slice.len();
                let (ts, level, msg) = format_log_line_for_tui(l);
                let (lvl_tag, lvl_style, msg_color) = match level {
                    "ERROR" => (
                        "ERR",
                        Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
                        Color::Red,
                    ),
                    "WARN" => (
                        "WRN",
                        Style::default()
                            .fg(Color::Yellow)
                            .add_modifier(Modifier::BOLD),
                        Color::Yellow,
                    ),
                    "DEBUG" | "TRACE" => (
                        "DBG",
                        Style::default().fg(Color::DarkGray),
                        Color::DarkGray,
                    ),
                    _ => (
                        "INF",
                        Style::default().fg(Color::Cyan),
                        if is_newest { Color::White } else { Color::Gray },
                    ),
                };
                let mut spans = Vec::with_capacity(4);
                spans.push(if is_newest {
                    Span::styled(
                        "▶ ",
                        Style::default()
                            .fg(Color::Cyan)
                            .add_modifier(Modifier::BOLD),
                    )
                } else {
                    Span::raw("  ")
                });
                if let Some(t) = ts {
                    spans.push(Span::styled(
                        format!("[{t}] "),
                        Style::default().fg(Color::DarkGray),
                    ));
                }
                spans.push(Span::styled(format!("{lvl_tag} "), lvl_style));
                spans.push(Span::styled(msg, Style::default().fg(msg_color)));
                Line::from(spans)
            })
            .collect()
    };

    let search_part = if app.searching_logs {
        format!(" · Buscar: {}_", app.log_search)
    } else if !app.log_search.is_empty() {
        format!(" · Filtro: '{}'", app.log_search)
    } else {
        String::new()
    };
    let title = if is_following {
        format!(
            " Registros [Consola ↓ · Auto-scroll · UTC · Nivel: {}]{search_part} ",
            app.log_filter.label()
        )
    } else {
        format!(
            " Registros [PAUSADO {}-{}/{} · ↓/G volver al final · Nivel: {}]{search_part} ",
            start + 1,
            end,
            logs.len(),
            app.log_filter.label()
        )
    };

    let paragraph = Paragraph::new(lines).block(panel_block(title, app.focus == FocusPanel::Logs));
    frame.render_widget(paragraph, area);
}

fn push_shortcut_spans(spans: &mut Vec<Span<'static>>, pairs: &[(&'static str, &'static str)]) {
    for (idx, (key, label)) in pairs.iter().enumerate() {
        if idx > 0 {
            spans.push(Span::styled(" · ", Style::default().fg(Color::DarkGray)));
        }
        spans.push(Span::styled(
            format!("[{key}]"),
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ));
        spans.push(Span::styled(
            format!(" {label}"),
            Style::default().fg(Color::Gray),
        ));
    }
}

fn draw_bottom_bar(frame: &mut ratatui::Frame, app: &AppState, area: Rect) {
    let bg = Color::Rgb(24, 28, 36);
    if app.searching_logs {
        let line = Line::from(vec![
            Span::styled(
                " BUSCAR ",
                Style::default()
                    .fg(Color::Black)
                    .bg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                " Escribiendo filtro en registros — ",
                Style::default().fg(Color::White),
            ),
            Span::styled(
                "[Enter/Esc]",
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(" Fijar · ", Style::default().fg(Color::Gray)),
            Span::styled(
                "[Backspace]",
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(" Borrar", Style::default().fg(Color::Gray)),
        ]);
        frame.render_widget(Paragraph::new(line).style(Style::default().bg(bg)), area);
        return;
    }

    let (badge_txt, badge_style) = match app.selected_endpoint() {
        EndpointSelection::Local => (
            " LOCAL ",
            Style::default()
                .fg(Color::Black)
                .bg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ),
        EndpointSelection::Remote(_) => (
            " REMOTO ",
            Style::default()
                .fg(Color::White)
                .bg(Color::Magenta)
                .add_modifier(Modifier::BOLD),
        ),
    };

    let mut spans = vec![Span::styled(badge_txt, badge_style), Span::raw(" ")];

    let ctx: &[(&str, &str)] = match app.focus {
        FocusPanel::Profiles => &[
            ("j/k", "Nav"),
            ("Enter", "Detalle"),
            ("a", "Attach"),
            ("n", "Nuevo"),
            ("e", "Editar"),
            ("D", "Doctor"),
            ("g", "Diag"),
            ("I", "Serv"),
        ],
        FocusPanel::Endpoints => &[
            ("j/k", "Nav"),
            ("s", "Start"),
            ("x", "Stop"),
            ("h", "Probar web"),
            ("D", "Doctor"),
            ("g", "Diag"),
            ("E", "Remediar"),
            ("L", "Logs"),
        ],
        FocusPanel::Cloud => &[
            ("c", "Crear VPS"),
            ("d", "Destruir"),
            ("u", "DuckDNS"),
            ("D", "Doctor"),
            ("P", "Pánico"),
        ],
        FocusPanel::Tunnels => &[
            ("s", "Start"),
            ("a", "Attach"),
            ("x", "Stop"),
            ("h", "Probar web"),
            ("R", "Reporte"),
            ("P", "Pánico"),
        ],
        FocusPanel::Logs => &[
            ("j/k", "Scroll"),
            ("G", "Al final"),
            ("l", "Nivel"),
            ("/", "Buscar"),
            ("Ctrl+L", "Limpiar"),
        ],
    };

    push_shortcut_spans(&mut spans, &[("Tab", "Panel"), (":", "Comandos")]);
    spans.push(Span::styled(" · ", Style::default().fg(Color::DarkGray)));
    push_shortcut_spans(&mut spans, ctx);
    spans.push(Span::styled(" · ", Style::default().fg(Color::DarkGray)));
    push_shortcut_spans(&mut spans, &[("?", "Ayuda"), ("q", "Salir")]);

    let bar = Paragraph::new(Line::from(spans)).style(Style::default().bg(bg));
    frame.render_widget(bar, area);
}

fn draw_modal(frame: &mut ratatui::Frame, app: &AppState) {
    let Some(modal) = &app.modal else {
        return;
    };

    match modal {
        ModalKind::ReportViewer {
            title,
            profile_name,
            lines,
            scroll,
        } => {
            let area = centered_rect(86, 82, frame.area());
            frame.render_widget(Clear, area);
            let visible_height = area.height.saturating_sub(3) as usize;
            let end = (*scroll + visible_height).min(lines.len());
            let body: Vec<Line> = lines[*scroll..end]
                .iter()
                .map(|l| Line::from(l.as_str()))
                .collect();
            let save_hint = if profile_name.is_some() {
                " | w Guardar MD+JSON"
            } else {
                ""
            };
            let block = Block::default()
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(Color::Cyan))
                .title(format!(
                    "{title} [↑/↓ Scroll | y/c Copiar{save_hint} | Esc Cerrar] "
                ));
            let p = Paragraph::new(body)
                .block(block)
                .wrap(Wrap { trim: false });
            frame.render_widget(p, area);
        }
        ModalKind::DoctorResult {
            title,
            lines,
            scroll,
        } => {
            let area = centered_rect(80, 72, frame.area());
            frame.render_widget(Clear, area);
            let visible_height = area.height.saturating_sub(3) as usize;
            let end = (*scroll + visible_height).min(lines.len());
            let body: Vec<Line> = lines[*scroll..end]
                .iter()
                .map(|(txt, col)| Line::from(Span::styled(txt.as_str(), Style::default().fg(*col))))
                .collect();
            let block = Block::default()
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(Color::Cyan))
                .title(format!("{title} [↑/↓ Scroll | Esc/Enter Cerrar] "));
            frame.render_widget(Paragraph::new(body).block(block).wrap(Wrap { trim: true }), area);
        }
        ModalKind::DiagViewer {
            title,
            snapshot,
            remote_endpoint,
            active_tab,
            scroll,
        } => {
            let area = centered_rect(88, 86, frame.area());
            frame.render_widget(Clear, area);
            let export_hint = if remote_endpoint.is_some() {
                "e Pull remoto"
            } else {
                "e Exportar .tar.gz"
            };
            let outer = Block::default()
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(Color::Cyan))
                .title(format!(" {title} "));
            let inner = outer.inner(area);
            frame.render_widget(outer, area);

            let chunks = Layout::default()
                .direction(Direction::Vertical)
                .constraints([
                    Constraint::Length(2),
                    Constraint::Min(4),
                    Constraint::Length(1),
                ])
                .split(inner);

            let tabs = [
                "[1] Resumen",
                "[2] Red y DNS",
                "[3] Servicios y Logs",
                "[4] Qué hacer",
            ];
            let tab_spans: Vec<Span> = tabs
                .iter()
                .enumerate()
                .flat_map(|(idx, lbl)| {
                    let st = if idx == *active_tab {
                        Style::default()
                            .fg(Color::Black)
                            .bg(Color::Cyan)
                            .add_modifier(Modifier::BOLD)
                    } else {
                        Style::default().fg(Color::Gray)
                    };
                    vec![Span::styled(format!(" {lbl} "), st), Span::raw("  ")]
                })
                .collect();
            frame.render_widget(
                Paragraph::new(Line::from(tab_spans)).block(
                    Block::default()
                        .borders(Borders::BOTTOM)
                        .border_style(Style::default().fg(Color::DarkGray)),
                ),
                chunks[0],
            );

            let lines = build_diag_tab_lines(snapshot, *active_tab);
            let visible_height = chunks[1].height as usize;
            let safe_scroll = (*scroll).min(lines.len().saturating_sub(1));
            let end = (safe_scroll + visible_height).min(lines.len());
            let body: Vec<Line> = lines[safe_scroll..end]
                .iter()
                .map(|(txt, col)| Line::from(Span::styled(txt.as_str(), Style::default().fg(*col))))
                .collect();
            frame.render_widget(Paragraph::new(body).wrap(Wrap { trim: false }), chunks[1]);

            let range_txt = if lines.is_empty() {
                "0/0".to_string()
            } else {
                format!("{}-{} de {}", safe_scroll + 1, end, lines.len())
            };
            let footer = Line::from(vec![
                Span::styled(
                    format!(" Líneas {range_txt} · "),
                    Style::default().fg(Color::DarkGray),
                ),
                Span::styled("[1-4/Tab]", Style::default().fg(Color::Cyan)),
                Span::styled(" Pestaña · ", Style::default().fg(Color::Gray)),
                Span::styled("[↑/↓]", Style::default().fg(Color::Cyan)),
                Span::styled(" Desplazar · ", Style::default().fg(Color::Gray)),
                Span::styled(format!("[{export_hint}]"), Style::default().fg(Color::Cyan)),
                Span::styled(" · ", Style::default().fg(Color::Gray)),
                Span::styled("[y]", Style::default().fg(Color::Cyan)),
                Span::styled(" Copiar · ", Style::default().fg(Color::Gray)),
                Span::styled("[Esc]", Style::default().fg(Color::Cyan)),
                Span::styled(" Cerrar", Style::default().fg(Color::Gray)),
            ]);
            frame.render_widget(
                Paragraph::new(footer).style(Style::default().bg(Color::Rgb(24, 28, 36))),
                chunks[2],
            );
        }
        ModalKind::RemoteAdminEditor {
            endpoint,
            field_idx,
            fields,
            validation_err,
        } => {
            let title = format!(
                " Remediación remota '{endpoint}' (RPC seguro) [Tab/↑/↓ Campo | Enter Revisar | Esc Cancelar] "
            );
            render_form_modal(frame, &title, *field_idx, fields, validation_err.as_deref());
        }
        ModalKind::ServiceWizard {
            remote_endpoint,
            profile,
            kind,
            system_scope,
            preview_lines,
            scroll,
        } => {
            let area = centered_rect(86, 82, frame.area());
            frame.render_widget(Clear, area);
            let target_lbl = remote_endpoint
                .as_deref()
                .map(|e| format!("Remoto: {e}"))
                .unwrap_or_else(|| "Local".to_string());
            let kind_lbl = match kind {
                ServiceKind::Tunnel => "Túnel (up)",
                ServiceKind::Agent => "Agente (agent)",
                ServiceKind::Watchdog => "Cloud Watchdog",
            };
            let scope_lbl = if *system_scope {
                "Sistema (--system)"
            } else {
                "Usuario"
            };
            let outer = Block::default()
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(Color::Cyan))
                .title(format!(
                    " Asistente de Servicios ({target_lbl}) [t Tipo | m Ámbito | i/Enter Instalar | u Quitar | Esc Cerrar] "
                ));
            let inner = outer.inner(area);
            frame.render_widget(outer, area);

            let chunks = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Length(3), Constraint::Min(4)])
                .split(inner);

            let hdr = Paragraph::new(format!(
                "Perfil: {profile} | Tipo [t]: {kind_lbl} | Ámbito [m]: {scope_lbl}\nVista previa exacta del servicio que se instalará (equivalente a --dry-run):"
            ))
            .style(Style::default().fg(Color::Yellow))
            .block(
                Block::default()
                    .borders(Borders::BOTTOM)
                    .border_style(Style::default().fg(Color::DarkGray)),
            );
            frame.render_widget(hdr, chunks[0]);

            let visible_height = chunks[1].height as usize;
            let safe_scroll = (*scroll).min(preview_lines.len().saturating_sub(1));
            let end = (safe_scroll + visible_height).min(preview_lines.len());
            let body: Vec<Line> = preview_lines[safe_scroll..end]
                .iter()
                .map(|l| Line::from(Span::styled(l.as_str(), Style::default().fg(Color::White))))
                .collect();
            frame.render_widget(Paragraph::new(body).wrap(Wrap { trim: false }), chunks[1]);
        }
        ModalKind::CommandPalette { query, selected } => {
            let area = centered_rect(72, 68, frame.area());
            frame.render_widget(Clear, area);
            let outer = Block::default()
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(Color::Cyan))
                .title(" Paleta de Comandos (tetherctl) [↑/↓ Elegir | Enter Ejecutar | Esc Cerrar] ");
            let inner = outer.inner(area);
            frame.render_widget(outer, area);

            let chunks = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Length(3), Constraint::Min(4)])
                .split(inner);

            let input = Paragraph::new(format!(" > {query}_"))
                .style(Style::default().fg(Color::Yellow))
                .block(
                    Block::default()
                        .borders(Borders::ALL)
                        .border_type(BorderType::Rounded)
                        .border_style(Style::default().fg(Color::DarkGray))
                        .title(" Filtrar acción "),
                );
            frame.render_widget(input, chunks[0]);

            let cmds = filter_palette_commands(query);
            let items: Vec<ListItem> = cmds
                .iter()
                .enumerate()
                .map(|(idx, cmd)| {
                    let is_sel = idx == *selected;
                    let prefix = if is_sel { "▶ " } else { "  " };
                    let line = Line::from(vec![
                        Span::styled(
                            format!("{prefix}{:<22}", cmd.label),
                            Style::default()
                                .fg(if is_sel { Color::Cyan } else { Color::White })
                                .add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(
                            format!("[{}] ", cmd.shortcut),
                            Style::default().fg(Color::Yellow),
                        ),
                        Span::styled(cmd.desc, Style::default().fg(Color::Gray)),
                    ]);
                    if is_sel {
                        ListItem::new(line).style(Style::default().bg(Color::Rgb(32, 38, 48)))
                    } else {
                        ListItem::new(line)
                    }
                })
                .collect();
            frame.render_widget(List::new(items), chunks[1]);
        }
        ModalKind::ProfileEditor {
            profile_name,
            field_idx,
            fields,
            validation_err,
        } => {
            let title = format!(
                " Editor de perfil '{profile_name}' [Tab/↑/↓ Campo | Enter Guardar | Esc Cancelar] "
            );
            render_form_modal(frame, &title, *field_idx, fields, validation_err.as_deref());
        }
        ModalKind::NewProfileWizard {
            field_idx,
            fields,
            validation_err,
        } => {
            let title =
                " Asistente: Nuevo perfil [Tab/↑/↓ Campo | Enter Guardar | Esc Cancelar] ";
            render_form_modal(frame, title, *field_idx, fields, validation_err.as_deref());
        }
        _ => {
            let (title, body, style) = match modal {
                ModalKind::ConfirmDestroy {
                    profile,
                    instance_id,
                    remote_endpoint,
                    step,
                } => {
                    if let Some(ep) = remote_endpoint {
                        let title = if *step == 1 {
                            " Confirmar destrucción remota (1/2) "
                        } else {
                            " DOBLE CONFIRMACIÓN remota (2/2) "
                        };
                        (
                            title,
                            format!(
                                "Se ordenará al endpoint '{ep}' destruir la instancia cloud del perfil '{profile}'.\nEsta acción es irreversible.\n\n[Enter / y] Continuar    [Esc / n] Cancelar"
                            ),
                            Style::default().fg(Color::White).bg(Color::Red),
                        )
                    } else {
                        let id_txt = instance_id.as_deref().unwrap_or("-");
                        (
                            " Confirmar destrucción cloud ",
                            format!(
                                "Se detendrán los túneles de '{profile}' y se DESTRUIRÁ la instancia {id_txt}.\nEsta acción detiene el cobro.\n\n[Enter / y] Confirmar    [Esc / n] Cancelar"
                            ),
                            Style::default().fg(Color::White).bg(Color::Red),
                        )
                    }
                }
                ModalKind::ConfirmCreate { profile, exists } => {
                    let verb = if *exists {
                        "RECREAR (destruir + crear)"
                    } else {
                        "CREAR"
                    };
                    (
                        " Confirmar aprovisionamiento cloud ",
                        format!(
                            "Se va a {verb} la instancia cloud para '{profile}'.\n{BILLING_WARNING}\n\n[Enter / y] Confirmar    [Esc / n] Cancelar"
                        ),
                        Style::default().fg(Color::White).bg(Color::Blue),
                    )
                }
                ModalKind::ConfirmPanic {
                    active_tunnels,
                    ephemeral_clouds,
                } => (
                    " BOTÓN DE PÁNICO ",
                    format!(
                        "Se detendrán TODOS los túneles activos ({active_tunnels}) y se destruirán TODAS las instancias cloud efímeras ({ephemeral_clouds}).\n\n[Enter / y] EJECUTAR PÁNICO    [Esc / n] Cancelar"
                    ),
                    Style::default().fg(Color::White).bg(Color::Red),
                ),
                ModalKind::ConfirmQuit { active_count } => (
                    " Confirmar salida ",
                    format!(
                        "Hay {active_count} túnel(es) activo(s).\nSalir de la TUI NO detiene los túneles supervisados ni el cobro cloud.\n\n[Enter / y / q] Salir    [Esc / n] Volver"
                    ),
                    Style::default().fg(Color::Black).bg(Color::Yellow),
                ),
                ModalKind::Help => (
                    concat!(" Ayuda — Atajos tetherctl v", env!("CARGO_PKG_VERSION"), " "),
                    concat!(
                        ": o Ctrl+P      : Abrir Paleta de Comandos (todas las acciones)\n",
                        "Tab / Shift+Tab : Cambiar panel (Perfiles/Endpoints/Enlace-Cloud/Túneles/Registros)\n",
                        "↑/↓, j/k, Rueda : Navegar listas/modales o leer logs (G/End vuelve al final)\n",
                        "Enter           : Ver detalle completo del perfil seleccionado\n",
                        "s / a / x / S   : Start / Attach (-L) / Stop / Sesión completa\n",
                        "h / c / d / u   : Health / Crear cloud / Destruir / DuckDNS\n",
                        "D / g / E / I   : Doctor / Diag pestañas / Remediar remoto / Servicios\n",
                        "L / R / P       : Logs remotos / Reporte (w=save) / Pánico\n",
                        "n / e / r / l   : Nuevo perfil / Editor / Refrescar / Nivel logs (/ buscar)\n",
                        "Paleta (:check-update) : Comprobar si hay actualización en GitHub Releases\n",
                        "q               : Salir  (Tip: `--agent` ya supervisa [agent].profiles)\n\n",
                        "[Esc / Enter] Cerrar"
                    )
                    .to_string(),
                    Style::default().fg(Color::White).bg(Color::DarkGray),
                ),
                ModalKind::ConfirmRemoteAdmin { summary, .. } => (
                    " Confirmar acción administrativa remota ",
                    format!("{summary}\n\n[Enter / y] Confirmar    [Esc / n] Cancelar"),
                    Style::default().fg(Color::Black).bg(Color::Yellow),
                ),
                ModalKind::ConfirmRemoteAdminBatch(batch) => (
                    " Confirmar remediación remota (audit.log) ",
                    format!("{}\n\n[Enter / y] Aplicar    [Esc / n] Cancelar", batch.summary),
                    Style::default().fg(Color::Black).bg(Color::Yellow),
                ),
                ModalKind::ConfirmClean { profile } => (
                    " Limpiar estado y logs locales ",
                    format!(
                        "Se borrarán state/{profile}.json, state/cloud-{profile}.json y logs rotados locales.\nNO afecta ninguna instancia cloud.\n\n[Enter / y] Confirmar    [Esc / n] Cancelar"
                    ),
                    Style::default().fg(Color::Black).bg(Color::Yellow),
                ),
                ModalKind::ConfirmReap { prefix } => (
                    " Limpiar instancias huérfanas (cloud reap) ",
                    format!(
                        "Se buscarán y DESTRUIRÁN en Vultr todas las instancias con prefijo '{prefix}' sin estado local.\n\n[Enter / y] Confirmar    [Esc / n] Cancelar"
                    ),
                    Style::default().fg(Color::White).bg(Color::Red),
                ),
                ModalKind::Error { title, body } => (
                    title.as_str(),
                    format!("{body}\n\n[Esc / Enter] Cerrar"),
                    Style::default().fg(Color::White).bg(Color::Red),
                ),
                ModalKind::ProfileDetail { profile } => {
                    let details = if let Some(p) = app.profiles.iter().find(|v| &v.name == profile) {
                        let err_txt = p
                            .runtime
                            .recent_errors
                            .last()
                            .map(|e| e.message.clone())
                            .unwrap_or_else(|| "Ninguno".to_string());
                        let proxy_txt = p.config.proxy_command.as_deref().unwrap_or("(ninguno)");
                        format!(
                            "Perfil: {}\nModo: {} ({})\nSSH: {}@{}:{}\nPuertos fallback: {:?}\nLocal bind: {}\nRemote bind: {}\nHealth URL: {}\nKeepalive jitter: {}s | ProxyCommand: {}\nÚltimo error: {}\n\n[Esc / Enter] Cerrar",
                            p.name,
                            p.config.mode,
                            p.config.lifecycle_mode_label(),
                            p.config.ssh_user,
                            p.config.ssh_host,
                            p.config.ssh_port,
                            p.config.effective_tunnel_ports(),
                            p.config.local_bind,
                            p.config.remote_bind,
                            p.config.effective_health_url(),
                            p.config.keepalive_jitter_secs,
                            proxy_txt,
                            err_txt
                        )
                    } else {
                        "Perfil no encontrado.\n\n[Esc / Enter] Cerrar".to_string()
                    };
                    (
                        " Detalle de perfil ",
                        details,
                        Style::default().fg(Color::White).bg(Color::Blue),
                    )
                }
                ModalKind::ReportViewer { .. }
                | ModalKind::DoctorResult { .. }
                | ModalKind::DiagViewer { .. }
                | ModalKind::CommandPalette { .. }
                | ModalKind::RemoteAdminEditor { .. }
                | ModalKind::ServiceWizard { .. }
                | ModalKind::ProfileEditor { .. }
                | ModalKind::NewProfileWizard { .. } => unreachable!(),
            };

            let popup = Popup::new(body.as_str()).title(title).style(style);
            frame.render_widget(popup, frame.area());
        }
    }
}

fn render_form_modal(
    frame: &mut ratatui::Frame,
    title: &str,
    field_idx: usize,
    fields: &[(&'static str, TextArea<'static>)],
    validation_err: Option<&str>,
) {
    let area = centered_rect(76, 80, frame.area());
    frame.render_widget(Clear, area);
    let outer = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(Color::Cyan))
        .title(title.to_string());
    let inner = outer.inner(area);
    frame.render_widget(outer, area);

    let mut constraints = vec![Constraint::Length(2); fields.len()];
    constraints.push(Constraint::Min(2));
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints(constraints)
        .split(inner);

    for (idx, (label, textarea)) in fields.iter().enumerate() {
        let cols = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Length(22), Constraint::Min(20)])
            .split(rows[idx]);
        let active = idx == field_idx;
        let lbl_style = if active {
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::Gray)
        };
        frame.render_widget(Paragraph::new(format!("{label}:")).style(lbl_style), cols[0]);
        let mut cloned = textarea.clone();
        let box_style = if active {
            Style::default().fg(Color::Yellow)
        } else {
            Style::default().fg(Color::DarkGray)
        };
        cloned.set_block(
            Block::default()
                .borders(Borders::BOTTOM)
                .border_style(box_style),
        );
        frame.render_widget(&cloned, cols[1]);
    }

    let footer_txt =
        validation_err.unwrap_or("Los cambios se validan antes de guardarse en tether.toml.");
    let footer_color = if validation_err.is_some() {
        Color::Red
    } else {
        Color::DarkGray
    };
    frame.render_widget(
        Paragraph::new(footer_txt).style(Style::default().fg(footer_color)),
        rows[fields.len()],
    );
}

fn centered_rect(percent_x: u16, percent_y: u16, area: Rect) -> Rect {
    let vert = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Percentage((100 - percent_y) / 2),
            Constraint::Percentage(percent_y),
            Constraint::Percentage((100 - percent_y) / 2),
        ])
        .split(area);
    Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage((100 - percent_x) / 2),
            Constraint::Percentage(percent_x),
            Constraint::Percentage((100 - percent_x) / 2),
        ])
        .split(vert[1])[1]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_palette_filters_by_id_and_description() {
        let all = filter_palette_commands("");
        assert_eq!(all.len(), PALETTE_COMMANDS.len());

        let doc = filter_palette_commands("doctor");
        assert_eq!(doc.len(), 1);
        assert_eq!(doc[0].id, "doctor");

        let dns = filter_palette_commands("duckdns");
        assert_eq!(dns.len(), 1);
        assert_eq!(dns[0].id, "cloud-dns");

        assert_eq!(filter_palette_commands("attach")[0].id, "attach");
        assert_eq!(filter_palette_commands("remote-edit")[0].id, "remote-edit");
        assert_eq!(
            filter_palette_commands("service-manager")[0].id,
            "service-manager"
        );
    }

    #[test]
    fn build_diag_tab_lines_renders_all_four_tabs() {
        use crate::diag::{HostInfo, NetworkSnapshot, ServiceSnapshot};
        use crate::supervisor::DoctorCheck;

        let snap = DiagSnapshot {
            timestamp: "2026-12-17T00:00:00Z".to_string(),
            profile: "lab-remote-linux".to_string(),
            mode: TunnelMode::Reverse,
            reason: "manual".to_string(),
            tetherctl_version: env!("CARGO_PKG_VERSION").to_string(),
            config_sha256: Some("abc".to_string()),
            host: HostInfo {
                hostname: "sede-01".to_string(),
                os: "Linux".to_string(),
                kernel: "6.8".to_string(),
                uptime_secs: Some(600),
            },
            checks: vec![DoctorCheck {
                name: "link".to_string(),
                status: CheckStatus::Pass,
                detail: "eth0 UP".to_string(),
            }],
            network: NetworkSnapshot {
                links: vec!["eth0 UP".to_string()],
                ..Default::default()
            },
            services: ServiceSnapshot {
                service_status: vec!["active (running)".to_string()],
                ..Default::default()
            },
            logs_tail: vec!["INFO started".to_string()],
            suggested_actions: vec!["Ninguna".to_string()],
            summary_sha256: "1234567890abcdef".to_string(),
            snapshot_sha256: "fedcba0987654321".to_string(),
        };

        let t0 = build_diag_tab_lines(&snap, 0);
        let t1 = build_diag_tab_lines(&snap, 1);
        let t2 = build_diag_tab_lines(&snap, 2);
        let t3 = build_diag_tab_lines(&snap, 3);
        assert!(t0.iter().any(|(l, _)| l.contains("RESULTADO: TODO OK")));
        assert!(t0.iter().any(|(l, _)| l.contains("Tarjeta de red")));
        assert!(t0.iter().any(|(l, _)| l.contains("eth0 UP")));
        assert!(t1.iter().any(|(l, _)| l.contains("Resumen rápido de red")));
        assert!(t1.iter().any(|(l, _)| l.contains("Interfaces")));
        assert!(t2.iter().any(|(l, _)| l.contains("active (running)")));
        assert!(!t2.iter().any(|(l, _)| l.contains("Some(")));
        assert!(t3.iter().any(|(l, _)| l.contains("Salvavidas USB")));
    }

    #[test]
    fn sanitize_display_cost_eliminates_negative_zero_and_nan() {
        let neg_zero: f64 = -0.0;
        assert!(neg_zero.is_sign_negative());
        let cleaned = sanitize_display_cost(neg_zero);
        assert_eq!(cleaned, 0.0);
        assert!(!cleaned.is_sign_negative());
        assert_eq!(format!("${cleaned:.4}"), "$0.0000");
        assert_eq!(sanitize_display_cost(f64::NAN), 0.0);
        assert_eq!(sanitize_display_cost(-1.25), 0.0);
        assert_eq!(sanitize_display_cost(0.0125), 0.0125);
    }

    #[test]
    fn compute_latency_stats_calculates_min_avg_max_and_last() {
        assert_eq!(compute_latency_stats(&[]), None);
        assert_eq!(
            compute_latency_stats(&[45, 70, 50, 83]),
            Some((83, 45, 62, 83))
        );
    }

    #[test]
    fn format_log_line_for_tui_normalizes_iso_and_deduplicates_error_level() {
        let (ts1, lvl1, msg1) =
            format_log_line_for_tui("2026-12-18T14:00:10.508648Z  INFO Esperando túnel...");
        assert_eq!(ts1.as_deref(), Some("14:00:10"));
        assert_eq!(lvl1, "INFO");
        assert_eq!(msg1, "Esperando túnel...");

        let (ts2, lvl2, msg2) = format_log_line_for_tui(
            "[14:00:14] INFO  ERROR: Timeout (60s): el endpoint remoto no expuso 127.0.0.1:9000",
        );
        assert_eq!(ts2.as_deref(), Some("14:00:14"));
        assert_eq!(lvl2, "ERROR");
        assert_eq!(
            msg2,
            "Timeout (60s): el endpoint remoto no expuso 127.0.0.1:9000"
        );

        let (ts3, lvl3, msg3) = format_log_line_for_tui("[09:05:00] WARN  Reintentando conexión");
        assert_eq!(ts3.as_deref(), Some("09:05:00"));
        assert_eq!(lvl3, "WARN");
        assert_eq!(msg3, "Reintentando conexión");
    }

    #[test]
    fn format_log_line_for_tui_strips_ansi_and_humanizes_tracing_fields() {
        let raw = "[2m2026-12-18T14:20:58.834135Z[0m [32m INFO[0m Túnel iniciado y bajo supervisión [3mprofile[0m[2m=[0mguajira-local [3mpid[0m[2m=[0mSome(240741) [3mmode[0m[2m=[0mlocal [3mssh_host[0m[2m=[0m149.28.100.218 [3mssh_port[0m[2m=[0m8080 [3mlocal_bind[0m[2m=[0m127.0.0.1:8080 [3mremote_bind[0m[2m=[0m127.0.0.1:9000";
        let (ts, lvl, msg) = format_log_line_for_tui(raw);
        assert_eq!(ts.as_deref(), Some("14:20:58"));
        assert_eq!(lvl, "INFO");
        assert!(!msg.contains("[0m"));
        assert!(!msg.contains("Some("));
        assert!(msg.contains("Túnel iniciado"));
        assert!(msg.contains("PID 240741"));
        assert!(msg.contains("VPS 149.28.100.218:8080"));
    }

    #[test]
    fn format_log_line_for_tui_handles_multibyte_spanish_accents_without_panic() {
        let samples = [
            "2026-12-18T14:20:59.229699Z  INFO Sesión SSH autenticada (-N, sin shell) mode=local ssh_host=149.28.100.218 ssh_port=8080",
            "2026-12-18T14:20:59Z INFO Túnel local (-L) activo local_bind=127.0.0.1:8080 remote_bind=127.0.0.1:9000",
            "2026-12-18T14:20:58Z INFO Señal de cierre recibida; cerrando sesión SSH local",
            "Conexión OK",
            "óóóóó",
            "áéíóúñ",
        ];
        for raw in samples {
            let (_ts, _lvl, msg) = format_log_line_for_tui(raw);
            assert!(!msg.is_empty());
        }
        let (_ts, lvl, msg) = format_log_line_for_tui(samples[0]);
        assert_eq!(lvl, "INFO");
        assert!(msg.contains("Sesión SSH autenticada con VPS 149.28.100.218:8080"));
    }

    #[test]
    fn log_console_autoscroll_pauses_on_scroll_up_and_resumes_at_bottom() {
        // Following at the bottom: new logs keep shifting window to the newest bottom lines.
        let (s0, e0, f0) = compute_log_window(20, 6, true, 0);
        assert_eq!((s0, e0, f0), (14, 20, true));

        let (s1, e1, f1) = compute_log_window(25, 6, true, 0);
        assert_eq!((s1, e1, f1), (19, 25, true));

        // Scroll up 3 lines from bottom pauses auto-scroll at line 16..22.
        let (follow, top) = apply_log_scroll_up(25, 6, true, 0, 3);
        assert!(!follow);
        assert_eq!(top, 16);

        // Even when 5 new logs arrive (25 -> 30), paused window stays on 16..22.
        let (s2, e2, f2) = compute_log_window(30, 6, follow, top);
        assert_eq!((s2, e2, f2), (16, 22, false));

        // Scrolling down partially stays paused.
        let (follow2, top2) = apply_log_scroll_down(30, 6, follow, top, 3);
        assert!(!follow2);
        assert_eq!(top2, 19);

        // Reaching bottom (max_top = 24) automatically re-enables auto-scroll.
        let (follow3, top3) = apply_log_scroll_down(30, 6, follow2, top2, 5);
        assert!(follow3);
        assert_eq!(top3, 24);
    }

    #[test]
    fn build_link_diagnosis_reports_clear_spanish_messages() {
        use crate::health::HealthResult;
        use chrono::Utc;

        let mut cfg = ProfileConfig {
            mode: TunnelMode::Local,
            ssh_host: "203.0.113.10".to_string(),
            ssh_port: 8080,
            tunnel_port: None,
            tunnel_ports: vec![],
            ssh_user: "root".to_string(),
            identity_file: Some("~/.ssh/id_ed25519".to_string()),
            local_bind: "127.0.0.1:8080".to_string(),
            remote_bind: "127.0.0.1:9000".to_string(),
            health_url: Some("http://127.0.0.1:8080/login.php".to_string()),
            check_interval_secs: 20,
            max_failures: 3,
            keepalive_jitter_secs: 0,
            proxy_command: None,
            backend: SshBackend::Russh,
            known_hosts_file: None,
            cloud_ttl_hours: 0,
            auto_destroy_on_stop: false,
            max_cost_usd: None,
            label_prefix: "tether".to_string(),
            cloud_region: None,
            cloud_plan: None,
            cloud_os: None,
            remote_agent: Some("guajira".to_string()),
            duckdns_domain: None,
        };
        let now = Utc::now();
        let mut runtime = ProfileRuntimeState {
            profile: "lab".to_string(),
            mode: TunnelMode::Local,
            local_bind: cfg.local_bind.clone(),
            remote_bind: cfg.remote_bind.clone(),
            ssh_host: cfg.ssh_host.clone(),
            ssh_port: cfg.ssh_port,
            active_tunnel_port: Some(8080),
            control_channel_connected: false,
            remote_endpoint_name: Some("guajira".to_string()),
            state: TunnelState::Running,
            supervisor_pid: Some(100),
            tunnel_pid: Some(101),
            started_at: Some(now),
            session_ended_at: None,
            updated_at: now,
            restart_count: 0,
            consecutive_failures: 0,
            last_health: Some(HealthResult {
                checked_at: now,
                url: "http://127.0.0.1:8080/login.php".to_string(),
                reachable: false,
                http_status: None,
                status_text: None,
                latency_ms: 15,
                headers: BTreeMap::new(),
                error: Some("connection refused".to_string()),
            }),
            latency_history: vec![45, 50],
            recent_errors: Vec::new(),
        };
        let view = ProfileView {
            name: "lab".to_string(),
            config: cfg.clone(),
            runtime: runtime.clone(),
            cloud: None,
        };
        let down_ep = RemoteEndpointStatus {
            connected: false,
            state_label: "DOWN".to_string(),
            pid: None,
            uptime: "-".to_string(),
            http_status: "-".to_string(),
        };
        let (msg_down, color_down) = build_link_diagnosis(&view, Some(&down_ep));
        assert!(msg_down.contains("guajira"));
        assert!(msg_down.contains("desconectado"));
        assert_eq!(color_down, Color::Yellow);

        runtime.last_health = Some(HealthResult {
            checked_at: now,
            url: "http://127.0.0.1:8080/login.php".to_string(),
            reachable: true,
            http_status: Some(200),
            status_text: Some("OK".to_string()),
            latency_ms: 42,
            headers: BTreeMap::new(),
            error: None,
        });
        let view_ok = ProfileView {
            name: "lab".to_string(),
            config: cfg.clone(),
            runtime: runtime.clone(),
            cloud: None,
        };
        let (msg_ok, color_ok) = build_link_diagnosis(&view_ok, None);
        assert!(msg_ok.contains("HTTP 200"));
        assert_eq!(color_ok, Color::Green);

        cfg.mode = TunnelMode::Reverse;
        runtime.state = TunnelState::Stopped;
        let view_stopped = ProfileView {
            name: "lab".to_string(),
            config: cfg,
            runtime,
            cloud: None,
        };
        let (msg_stop, color_stop) = build_link_diagnosis(&view_stopped, None);
        assert!(msg_stop.contains("detenido"));
        assert_eq!(color_stop, Color::DarkGray);
    }

    #[test]
    fn tui_draw_ui_and_modals_render_without_panic_on_spanish_data() {
        use crate::config::EndpointConfig;
        use crate::diag::{HostInfo, NetworkSnapshot, ServiceSnapshot};
        use crate::health::HealthResult;
        use crate::supervisor::DoctorCheck;
        use ratatui::backend::TestBackend;

        let now = Utc::now();
        let prof_cfg = ProfileConfig {
            mode: TunnelMode::Local,
            ssh_host: "203.0.113.10".to_string(),
            ssh_port: 8080,
            tunnel_port: None,
            tunnel_ports: vec![8080, 443],
            ssh_user: "root".to_string(),
            identity_file: Some("~/.ssh/id_ed25519".to_string()),
            local_bind: "127.0.0.1:8080".to_string(),
            remote_bind: "127.0.0.1:9000".to_string(),
            health_url: Some("http://127.0.0.1:8080/visionweb/login.php".to_string()),
            check_interval_secs: 20,
            max_failures: 3,
            keepalive_jitter_secs: 0,
            proxy_command: None,
            backend: SshBackend::Russh,
            known_hosts_file: None,
            cloud_ttl_hours: 0,
            auto_destroy_on_stop: false,
            max_cost_usd: None,
            label_prefix: "tether".to_string(),
            cloud_region: None,
            cloud_plan: None,
            cloud_os: None,
            remote_agent: Some("guajira".to_string()),
            duckdns_domain: None,
        };
        let mut profiles_map = BTreeMap::new();
        profiles_map.insert("guajira-local".to_string(), prof_cfg.clone());
        let mut endpoints_map = BTreeMap::new();
        endpoints_map.insert(
            "guajira".to_string(),
            EndpointConfig {
                vps_host: "203.0.113.10".to_string(),
                vps_port: 8080,
                vps_user: "root".to_string(),
                identity_file: Some("~/.ssh/id_ed25519".to_string()),
                control_port: 9010,
                token_env: "TETHER_AGENT_TOKEN".to_string(),
                known_hosts_file: None,
            },
        );
        endpoints_map.insert(
            "valledupar".to_string(),
            EndpointConfig {
                vps_host: "203.0.113.10".to_string(),
                vps_port: 8080,
                vps_user: "root".to_string(),
                identity_file: Some("~/.ssh/id_ed25519".to_string()),
                control_port: 9011,
                token_env: "TETHER_AGENT_TOKEN".to_string(),
                known_hosts_file: None,
            },
        );
        let cfg = Config {
            profiles: profiles_map,
            endpoints: endpoints_map,
            ..Config::default()
        };

        let runtime = ProfileRuntimeState {
            profile: "guajira-local".to_string(),
            mode: TunnelMode::Local,
            local_bind: prof_cfg.local_bind.clone(),
            remote_bind: prof_cfg.remote_bind.clone(),
            ssh_host: prof_cfg.ssh_host.clone(),
            ssh_port: 8080,
            active_tunnel_port: Some(8080),
            control_channel_connected: false,
            remote_endpoint_name: Some("guajira".to_string()),
            state: TunnelState::Running,
            supervisor_pid: Some(240741),
            tunnel_pid: Some(240742),
            started_at: Some(now),
            session_ended_at: None,
            updated_at: now,
            restart_count: 0,
            consecutive_failures: 0,
            last_health: Some(HealthResult {
                checked_at: now,
                url: "http://127.0.0.1:8080/visionweb/login.php".to_string(),
                reachable: true,
                http_status: Some(200),
                status_text: Some("OK".to_string()),
                latency_ms: 140,
                headers: BTreeMap::new(),
                error: None,
            }),
            latency_history: vec![120, 140, 130, 220],
            recent_errors: Vec::new(),
        };

        let mut remote_statuses = BTreeMap::new();
        remote_statuses.insert(
            "guajira".to_string(),
            RemoteEndpointStatus {
                connected: true,
                state_label: "running".to_string(),
                pid: Some(24788),
                uptime: "3h 50m".to_string(),
                http_status: "200".to_string(),
            },
        );
        remote_statuses.insert(
            "valledupar".to_string(),
            RemoteEndpointStatus {
                connected: false,
                state_label: "DESCONECTADO".to_string(),
                pid: None,
                uptime: "-".to_string(),
                http_status: "-".to_string(),
            },
        );

        let mut list_state = ListState::default();
        list_state.select(Some(0));
        let mut endpoint_list_state = ListState::default();
        endpoint_list_state.select(Some(0));

        let (tx, _rx) = mpsc::unbounded_channel();
        let mut app = AppState {
            config_path: PathBuf::from("tether.toml"),
            cfg,
            filter_profile: None,
            refresh_secs: 2,
            profiles: vec![ProfileView {
                name: "guajira-local".to_string(),
                config: prof_cfg,
                runtime,
                cloud: None,
            }],
            list_state,
            endpoint_list_state,
            agent_state: None,
            remote_statuses,
            remote_poll_inflight: false,
            focus: FocusPanel::Profiles,
            log_filter: LogLevelFilter::All,
            log_search: String::new(),
            searching_logs: false,
            log_scroll: 0,
            log_follow: true,
            log_viewport_height: 6,
            app_logs: Vec::new(),
            file_logs: vec![
                "[2m2026-12-18T14:20:58.676165Z[0m [32m INFO[0m Señal de cierre recibida; cerrando sesión SSH local".to_string(),
                "[2m2026-12-18T14:20:58.834135Z[0m [32m INFO[0m Túnel iniciado y bajo supervisión [3mprofile[0m[2m=[0mguajira-local [3mpid[0m[2m=[0mSome(240741) [3mmode[0m[2m=[0mlocal [3mssh_host[0m[2m=[0m203.0.113.10 [3mssh_port[0m[2m=[0m8080 [3mlocal_bind[0m[2m=[0m127.0.0.1:8080 [3mremote_bind[0m[2m=[0m127.0.0.1:9000".to_string(),
                "[2m2026-12-18T14:20:59.229699Z[0m [32m INFO[0m Sesión SSH autenticada (-N, sin shell) [3mmode[0m[2m=[0mlocal [3mssh_host[0m[2m=[0m203.0.113.10 [3mssh_port[0m[2m=[0m8080".to_string(),
                "[2m2026-12-18T14:20:59.229865Z[0m [32m INFO[0m Túnel local (-L) activo [3mlocal_bind[0m[2m=[0m127.0.0.1:8080 [3mremote_bind[0m[2m=[0m127.0.0.1:9000".to_string(),
                "2026-12-18T14:21:00Z WARN  Conexión lenta en prueba".to_string(),
            ],
            logs_cleared_at: 0,
            busy_label: None,
            toast: None,
            throbber_state: ThrobberState::default(),
            modal: None,
            tx,
        };
        app.push_app_log("TUI lista.");
        app.push_app_log_level("ERROR", "Fallo simulado de prueba");

        let buffer_to_text = |term: &Terminal<TestBackend>| -> String {
            let buf = term.backend().buffer();
            let mut out = String::new();
            for y in 0..buf.area.height {
                for x in 0..buf.area.width {
                    if let Some(cell) = buf.cell((x, y)) {
                        out.push_str(cell.symbol());
                    }
                }
                out.push('\n');
            }
            out
        };

        for (w, h) in [(140u16, 40u16), (90u16, 26u16)] {
            let backend = TestBackend::new(w, h);
            let mut terminal = Terminal::new(backend).unwrap();
            for panel in [
                FocusPanel::Profiles,
                FocusPanel::Endpoints,
                FocusPanel::Cloud,
                FocusPanel::Tunnels,
                FocusPanel::Logs,
            ] {
                app.focus = panel;
                terminal.draw(|f| draw_ui(f, &mut app)).unwrap();
            }
            let rendered = buffer_to_text(&terminal);
            assert!(rendered.contains("Estado del Enlace y VPS"));
            assert!(rendered.contains("Auto-scroll"));
            assert!(rendered.contains("Sesión SSH autenticada"));
            assert!(!rendered.contains("[2m"));
            assert!(!rendered.contains("[0m"));

            app.log_follow = false;
            app.log_scroll = 0;
            terminal.draw(|f| draw_ui(f, &mut app)).unwrap();
            let paused = buffer_to_text(&terminal);
            assert!(paused.contains("PAUSADO"));
            app.log_follow = true;
        }

        let snap = Box::new(DiagSnapshot {
            timestamp: "2026-12-18T14:32:58Z".to_string(),
            profile: "guajira-local".to_string(),
            mode: TunnelMode::Local,
            reason: "manual".to_string(),
            tetherctl_version: env!("CARGO_PKG_VERSION").to_string(),
            config_sha256: Some("abc".to_string()),
            host: HostInfo {
                hostname: "fedora-ctrl".to_string(),
                os: "Fedora Linux".to_string(),
                kernel: "6.8".to_string(),
                uptime_secs: Some(600),
            },
            checks: vec![DoctorCheck {
                name: "dhcp".to_string(),
                status: CheckStatus::Pass,
                detail: "wlp2s0 UP 192.168.0.31/24 fe80::1/64".to_string(),
            }],
            network: NetworkSnapshot {
                links: vec!["wlp2s0 UP".to_string()],
                addrs: vec!["wlp2s0 UP 192.168.0.31/24".to_string()],
                ..Default::default()
            },
            services: ServiceSnapshot {
                service_status: vec!["active (running)".to_string()],
                ..Default::default()
            },
            logs_tail: vec!["[2m2026-12-18T14:20:59Z[0m [32m INFO[0m Sesión SSH autenticada mode=local ssh_host=203.0.113.10 ssh_port=8080".to_string()],
            suggested_actions: Vec::new(),
            summary_sha256: "1234567890abcdef".to_string(),
            snapshot_sha256: "fedcba0987654321".to_string(),
        });

        let backend = TestBackend::new(140, 40);
        let mut terminal = Terminal::new(backend).unwrap();
        for tab in 0..4 {
            app.modal = Some(ModalKind::DiagViewer {
                title: "Snapshot Diag".to_string(),
                snapshot: snap.clone(),
                remote_endpoint: None,
                active_tab: tab,
                scroll: 0,
            });
            terminal.draw(|f| draw_ui(f, &mut app)).unwrap();
        }
        app.modal = Some(ModalKind::DoctorResult {
            title: "Doctor".to_string(),
            lines: vec![("RESULTADO: TODO OK".to_string(), Color::Green)],
            scroll: 0,
        });
        terminal.draw(|f| draw_ui(f, &mut app)).unwrap();
        app.modal = Some(ModalKind::Help);
        terminal.draw(|f| draw_ui(f, &mut app)).unwrap();
    }
}
