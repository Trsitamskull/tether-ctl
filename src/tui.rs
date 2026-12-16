use std::collections::BTreeMap;
use std::io::{self, Write as _};
use std::path::PathBuf;
use std::process::Stdio;
use std::time::{Duration, Instant};

use anyhow::Result;
use chrono::Utc;
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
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
    Block, Borders, Cell, Clear, Gauge, List, ListItem, ListState, Paragraph, Row, Sparkline,
    Table, Wrap,
};
use ratatui_textarea::TextArea;
use serde_json::Value;
use throbber_widgets_tui::{CLOCK, Throbber, ThrobberState, WhichUse};
use tokio::sync::mpsc;
use tui_popup::Popup;

use crate::agent::{AgentRuntimeState, AgentStateStore};
use crate::cloud::{
    BILLING_WARNING, CloudInstanceState, CloudStateStore, build_vultr_provider,
    cloud_create_with_provider, cloud_destroy_with_provider, cloud_recreate_with_provider,
};
use crate::config::{Config, ProfileConfig, SshBackend, TunnelMode};
use crate::health::{check_health, sanitize_text};
use crate::remote::{call_remote_rpc, list_configured_endpoints, resolve_remote_target};
use crate::report::{build_report, render_markdown};
use crate::supervisor::{
    ProfileRuntimeState, StateStore, TunnelState, format_duration, load_or_default_state,
    read_recent_log_lines, spawn_detached_supervisor, stop_profile_tunnel,
};

struct TerminalGuard;

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let _ = execute!(io::stdout(), LeaveAlternateScreen);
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
        lines: Vec<String>,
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
    app_logs: Vec<String>,
    file_logs: Vec<String>,
    logs_cleared_at: usize,
    busy_label: Option<String>,
    throbber_state: ThrobberState,
    modal: Option<ModalKind>,
    tx: mpsc::UnboundedSender<TuiEvent>,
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

        let ep_len = 1 + self.cfg.remote_endpoints.len();
        if self.endpoint_list_state.selected().is_none_or(|i| i >= ep_len) {
            self.endpoint_list_state.select(Some(0));
        }

        self.file_logs = read_recent_log_lines(200);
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
        let ts = Utc::now().format("%H:%M:%S");
        let clean = sanitize_text(&msg.into());
        self.app_logs.push(format!("[{ts}] INFO  {clean}"));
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
        combined
            .into_iter()
            .filter(|l| self.log_filter.matches(l))
            .filter(|l| {
                self.log_search.is_empty()
                    || l.to_ascii_lowercase()
                        .contains(&self.log_search.to_ascii_lowercase())
            })
            .collect()
    }

    fn active_tunnel_count(&self) -> usize {
        self.profiles
            .iter()
            .filter(|p| p.runtime.state != TunnelState::Stopped)
            .count()
    }

    fn total_estimated_cost_usd(&self) -> f64 {
        let now = Utc::now();
        self.profiles
            .iter()
            .filter_map(|p| p.cloud.as_ref().map(|c| c.estimated_cost_usd(now)))
            .sum()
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
        let _ = disable_raw_mode();
        let _ = execute!(io::stdout(), LeaveAlternateScreen);
        default_hook(info);
    }));

    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen)?;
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
        app_logs: Vec::new(),
        file_logs: Vec::new(),
        logs_cleared_at: 0,
        busy_label: None,
        throbber_state: ThrobberState::default(),
        modal: None,
        tx,
    };
    app.refresh_data();
    app.push_app_log("TUI v0.3.0 iniciada. '?' ayuda | 'e' editar | 'R' reporte | 'P' pánico.");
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
                TuiEvent::OpFinished {
                    ok_msg,
                    err_msg,
                    refresh,
                } => {
                    app.busy_label = None;
                    if let Some(msg) = ok_msg {
                        app.push_app_log(msg);
                    }
                    if let Some(err) = err_msg {
                        let clean = sanitize_text(&err);
                        app.push_app_log(format!("ERROR: {clean}"));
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

        if event::poll(Duration::from_millis(80))?
            && let Event::Key(key) = event::read()?
            && key.kind == KeyEventKind::Press
            && handle_key(&mut app, key)
        {
            break;
        }
    }

    Ok(())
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
            FocusPanel::Logs => app.log_scroll = app.log_scroll.saturating_add(1),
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
            FocusPanel::Logs => app.log_scroll = app.log_scroll.saturating_sub(1),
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
        KeyCode::Char('R') => {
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
                    lines,
                    scroll: 0,
                });
            }
        }
        KeyCode::Char('e') => {
            if let Some(view) = app.selected_profile() {
                app.modal = Some(build_editor_modal(&view.name, &view.config));
            }
        }
        KeyCode::Char('n') => {
            app.modal = Some(build_new_profile_wizard());
        }
        KeyCode::Char('l') => {
            if modifiers.contains(KeyModifiers::CONTROL) {
                let total = app.file_logs.len() + app.app_logs.len();
                app.logs_cleared_at = total;
                app.log_scroll = 0;
            } else {
                app.log_filter = app.log_filter.next();
                app.log_scroll = 0;
            }
        }
        KeyCode::Char('/') => {
            app.focus = FocusPanel::Logs;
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
            lines,
            mut scroll,
        } => match code {
            KeyCode::Esc | KeyCode::Char('q') | KeyCode::Enter => {}
            KeyCode::Down | KeyCode::Char('j') => {
                scroll = scroll.saturating_add(1).min(lines.len().saturating_sub(1));
                app.modal = Some(ModalKind::ReportViewer {
                    title,
                    lines,
                    scroll,
                });
            }
            KeyCode::Up | KeyCode::Char('k') => {
                scroll = scroll.saturating_sub(1);
                app.modal = Some(ModalKind::ReportViewer {
                    title,
                    lines,
                    scroll,
                });
            }
            KeyCode::Char('c') | KeyCode::Char('y') => {
                let text = lines.join("\n");
                let copied = copy_to_clipboard(&text);
                app.push_app_log(if copied {
                    "Reporte Markdown copiado al portapapeles."
                } else {
                    "No se encontró utilidad de portapapeles (wl-copy/xclip/xsel/clip)."
                });
                app.modal = Some(ModalKind::ReportViewer {
                    title,
                    lines,
                    scroll,
                });
            }
            _ => {
                app.modal = Some(ModalKind::ReportViewer {
                    title,
                    lines,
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

    let main_cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Length(30), Constraint::Min(45)])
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
    let total_cost = app.total_estimated_cost_usd();

    let (active_name, ttl_str, health_label, health_color) = match app.selected_profile() {
        Some(p) => {
            let ttl = p
                .cloud
                .as_ref()
                .map(|c| c.format_ttl_remaining(now))
                .unwrap_or_else(|| p.config.lifecycle_mode_label().to_string());
            let (hl, hc) = match &p.runtime.last_health {
                Some(h) if h.reachable && h.http_status.is_some_and(|c| (200..400).contains(&c)) => {
                    (format!("OK {}", h.http_status.unwrap_or(200)), Color::Green)
                }
                Some(h) if h.reachable => {
                    (format!("WARN {}", h.http_status.unwrap_or(0)), Color::Yellow)
                }
                Some(_) => ("ERR".to_string(), Color::Red),
                None => ("SIN SONDA".to_string(), Color::DarkGray),
            };
            (p.name.as_str(), ttl, hl, hc)
        }
        None => ("-", "-".to_string(), "-".to_string(), Color::DarkGray),
    };

    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Min(40), Constraint::Length(38)])
        .split(area);

    let line = Line::from(vec![
        Span::styled(
            " tetherctl v0.3 ",
            Style::default()
                .fg(Color::Black)
                .bg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(format!(
            "  Perfil: {active_name} | {utc_str} | Costo: ${total_cost:.4} | TTL: {ttl_str} | Salud: "
        )),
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
            .border_style(Style::default().fg(Color::DarkGray)),
    );
    frame.render_widget(bar, cols[0]);

    let spinner_block = Block::default()
        .borders(Borders::ALL)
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
    } else {
        let ctrl_txt = match &app.agent_state {
            Some(a) if a.connected => "Canal ctrl: OK",
            Some(_) => "Canal ctrl: CAIDO",
            None => "Sin agente local",
        };
        let ctrl_color = match &app.agent_state {
            Some(a) if a.connected => Color::Green,
            Some(_) => Color::Red,
            None => Color::DarkGray,
        };
        frame.render_widget(
            Paragraph::new(format!("{ctrl_txt} | {}s", app.refresh_secs))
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
                crate::config::TunnelMode::Local => "L",
                crate::config::TunnelMode::Reverse => "R",
            };
            let life_short = if p.config.is_ephemeral() {
                "EFIM"
            } else {
                "PERS"
            };
            ListItem::new(Line::from(vec![
                Span::styled(
                    format!("[{tag}] "),
                    Style::default().fg(color).add_modifier(Modifier::BOLD),
                ),
                Span::raw(format!("{} ", p.name)),
                Span::styled(
                    format!("({mode_short}/{life_short})"),
                    Style::default().fg(Color::DarkGray),
                ),
            ]))
        })
        .collect();

    let list = List::new(items)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(panel_border_style(app.focus == FocusPanel::Profiles))
                .title(" Perfiles "),
        )
        .highlight_style(
            Style::default()
                .bg(Color::DarkGray)
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        );

    frame.render_stateful_widget(list, area, &mut app.list_state);
}

fn draw_endpoints_panel(frame: &mut ratatui::Frame, app: &mut AppState, area: Rect) {
    let mut items = Vec::new();
    let local_tag = match &app.agent_state {
        Some(a) if a.connected => ("[CTRL-OK]", Color::Green),
        Some(_) => ("[CTRL-DOWN]", Color::Red),
        None => ("[LOCAL]", Color::Cyan),
    };
    items.push(ListItem::new(Line::from(vec![
        Span::styled(
            format!("{} ", local_tag.0),
            Style::default().fg(local_tag.1).add_modifier(Modifier::BOLD),
        ),
        Span::raw("Este equipo"),
    ])));

    for ep in list_configured_endpoints(&app.cfg) {
        let line = match app.remote_statuses.get(&ep.name) {
            Some(st) if st.connected => {
                let pid_txt = st
                    .pid
                    .map(|p| p.to_string())
                    .unwrap_or_else(|| "-".to_string());
                Line::from(vec![
                    Span::styled(
                        "[OK] ",
                        Style::default().fg(Color::Green).add_modifier(Modifier::BOLD),
                    ),
                    Span::raw(format!(
                        "{} ({} | PID {} | HTTP {} | {})",
                        ep.name, st.state_label, pid_txt, st.http_status, st.uptime
                    )),
                ])
            }
            Some(_) => Line::from(vec![
                Span::styled(
                    "[CAIDO] ",
                    Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
                ),
                Span::raw(format!("{} (sin canal :{})", ep.name, ep.control_port)),
            ]),
            None => Line::from(vec![
                Span::styled("[...] ", Style::default().fg(Color::Yellow)),
                Span::raw(format!("{} (consultando)", ep.name)),
            ]),
        };
        items.push(ListItem::new(line));
    }

    let list = List::new(items)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(panel_border_style(app.focus == FocusPanel::Endpoints))
                .title(" Endpoints (Local / Remotos) "),
        )
        .highlight_style(
            Style::default()
                .bg(Color::DarkGray)
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        );

    frame.render_stateful_widget(list, area, &mut app.endpoint_list_state);
}

fn draw_cloud_panel(frame: &mut ratatui::Frame, app: &AppState, area: Rect) {
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(panel_border_style(app.focus == FocusPanel::Cloud))
        .title(" Instancia Cloud / Costo y TTL ");
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let split = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(4), Constraint::Length(1)])
        .split(inner);

    let now = Utc::now();
    let (lines, ratio, gauge_label, gauge_color) = match app.selected_profile() {
        Some(p) => match &p.cloud {
            Some(c) => {
                let cost = c.estimated_cost_usd(now);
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
                let txt = vec![
                    Line::from(format!(
                        "ID: {} | IP: {} | Región: {} | Plan: {} | Puerto: {}",
                        c.instance_id, c.ip, c.region, c.plan, c.tunnel_port
                    )),
                    Line::from(format!(
                        "Estado: {} | Uptime: {} | Tarifa: ${:.4}/h | Modo: {}",
                        c.status,
                        format_duration(c.uptime_secs(now)),
                        c.hourly_rate_usd,
                        if c.is_persistent() { "persistente" } else { "efímero" }
                    )),
                    Line::from(Span::styled(
                        BILLING_WARNING,
                        Style::default().fg(Color::Yellow),
                    )),
                ];
                (txt, pct, g_label, color)
            }
            None => (
                vec![
                    Line::from(format!(
                        "Perfil '{}' sin instancia cloud activa (modo: {}, host: {}).",
                        p.name,
                        p.config.lifecycle_mode_label(),
                        p.config.ssh_host
                    )),
                    Line::from("Presiona 'c' para crear en Vultr o 'e' para editar perfil."),
                    Line::from(Span::styled(
                        BILLING_WARNING,
                        Style::default().fg(Color::DarkGray),
                    )),
                ],
                0.0,
                "Sin consumo cloud activo".to_string(),
                Color::DarkGray,
            ),
        },
        None => (
            vec![Line::from("No hay perfiles cargados.")],
            0.0,
            "-".to_string(),
            Color::DarkGray,
        ),
    };

    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }), split[0]);
    let gauge = Gauge::default()
        .ratio(ratio)
        .label(gauge_label)
        .gauge_style(Style::default().fg(gauge_color).bg(Color::Black));
    frame.render_widget(gauge, split[1]);
}

fn draw_tunnels_panel(frame: &mut ratatui::Frame, app: &AppState, area: Rect) {
    let now = Utc::now();
    let header = Row::new([
        "PROFILE",
        "MODE",
        "LOCAL_BIND",
        "REMOTE_BIND",
        "PORT",
        "PID",
        "STATE",
        "LAST_HEALTH",
        "HTTP_STATUS",
        "UPTIME",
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
        let state_style = match st.state {
            TunnelState::Running => Style::default().fg(Color::Green).add_modifier(Modifier::BOLD),
            TunnelState::Reconnecting => {
                Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD)
            }
            TunnelState::Stopped => Style::default().fg(Color::Red),
        };
        let (lh, hs, hstyle) = match &st.last_health {
            Some(h) => {
                let ts = h.checked_at.format("%H:%M:%S").to_string();
                match h.http_status {
                    Some(c) if (200..400).contains(&c) => {
                        (ts, format!("{c} ({}ms)", h.latency_ms), Style::default().fg(Color::Green))
                    }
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
            Cell::from(st.state.to_string()).style(state_style),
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
            Constraint::Length(12),
            Constraint::Length(10),
            Constraint::Length(12),
            Constraint::Min(9),
        ],
    )
    .header(header)
    .block(
        Block::default()
            .borders(Borders::ALL)
            .border_style(panel_border_style(app.focus == FocusPanel::Tunnels))
            .title(" Túneles SSH "),
    );

    frame.render_widget(table, area);
}

fn draw_latency_sparkline(frame: &mut ratatui::Frame, app: &AppState, area: Rect) {
    let data: Vec<u64> = app
        .selected_profile()
        .map(|p| p.runtime.latency_history.clone())
        .unwrap_or_default();
    let last_ms = data.last().copied().unwrap_or(0);
    let title = format!(" Latencia HTTP (últimos {} checks, actual: {} ms) ", data.len(), last_ms);
    let spark = Sparkline::default()
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(Style::default().fg(Color::DarkGray))
                .title(title),
        )
        .data(&data)
        .style(Style::default().fg(Color::Cyan));
    frame.render_widget(spark, area);
}

fn draw_logs_panel(frame: &mut ratatui::Frame, app: &AppState, area: Rect) {
    let logs = app.visible_logs();
    let inner_height = area.height.saturating_sub(2) as usize;
    let max_scroll = logs.len().saturating_sub(inner_height);
    let scroll_from_bottom = app.log_scroll.min(max_scroll);
    let end = logs.len().saturating_sub(scroll_from_bottom);
    let start = end.saturating_sub(inner_height);

    let lines: Vec<Line> = if logs.is_empty() {
        vec![Line::from(Span::styled(
            "Sin registros para el filtro actual.",
            Style::default().fg(Color::DarkGray),
        ))]
    } else {
        logs[start..end]
            .iter()
            .map(|l| {
                let style = if l.contains("ERROR") {
                    Style::default().fg(Color::Red)
                } else if l.contains("WARN") {
                    Style::default().fg(Color::Yellow)
                } else {
                    Style::default().fg(Color::Gray)
                };
                Line::from(Span::styled(l.clone(), style))
            })
            .collect()
    };

    let search_part = if app.searching_logs {
        format!(" | Buscar: {}_", app.log_search)
    } else if !app.log_search.is_empty() {
        format!(" | Filtro: '{}'", app.log_search)
    } else {
        String::new()
    };
    let title = format!(" Logs [Nivel: {}]{search_part} ", app.log_filter.label());

    let paragraph = Paragraph::new(lines).block(
        Block::default()
            .borders(Borders::ALL)
            .border_style(panel_border_style(app.focus == FocusPanel::Logs))
            .title(title),
    );
    frame.render_widget(paragraph, area);
}

fn draw_bottom_bar(frame: &mut ratatui::Frame, app: &AppState, area: Rect) {
    let target_tag = match app.selected_endpoint() {
        EndpointSelection::Local => "LOCAL",
        EndpointSelection::Remote(_) => "REMOTO",
    };
    let text = if app.searching_logs {
        " Escribiendo búsqueda en logs — [Enter/Esc] Fijar | [Backspace] Borrar".to_string()
    } else {
        format!(
            " [{target_tag}] [Tab] Panel [j/k] Nav [s] Start [x] Stop [c] Crear [d] Destruir [h] Health [n] Nuevo [e] Editar [R] Reporte [P] Pánico [?] Ayuda [q] Salir"
        )
    };
    let bar = Paragraph::new(text).style(Style::default().fg(Color::Black).bg(Color::Gray));
    frame.render_widget(bar, area);
}

fn draw_modal(frame: &mut ratatui::Frame, app: &AppState) {
    let Some(modal) = &app.modal else {
        return;
    };

    match modal {
        ModalKind::ReportViewer {
            title,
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
            let block = Block::default()
                .borders(Borders::ALL)
                .border_style(Style::default().fg(Color::Cyan))
                .title(format!("{title} [↑/↓ Scroll | y/c Copiar | Esc Cerrar] "));
            let p = Paragraph::new(body)
                .block(block)
                .wrap(Wrap { trim: false });
            frame.render_widget(p, area);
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
                    " Ayuda — Atajos tetherctl v0.3.0 ",
                    concat!(
                        "Tab / Shift+Tab : Cambiar panel (Perfiles/Endpoints/Cloud/Túneles/Logs)\n",
                        "↑/↓ o j/k       : Navegar lista o scroll en logs\n",
                        "Enter           : Ver detalle del perfil seleccionado\n",
                        "s / x / h       : Start / Stop / Health (en endpoint Local o Remoto)\n",
                        "c / d           : Crear-Recrear / Destruir cloud (doble confirm. remoto)\n",
                        "n / e / R / P   : Nuevo perfil / Editor / Visor reporte / Botón de Pánico\n",
                        "r / l / /       : Refrescar / Nivel logs / Buscar en logs\n",
                        "q               : Salir\n\n",
                        "[Esc / Enter] Cerrar"
                    )
                    .to_string(),
                    Style::default().fg(Color::White).bg(Color::DarkGray),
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
                        format!(
                            "Perfil: {}\nModo: {} ({})\nSSH: {}@{}:{}\nPuertos fallback: {:?}\nLocal bind: {}\nRemote bind: {}\nHealth URL: {}\nÚltimo error: {}\n\n[Esc / Enter] Cerrar",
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
