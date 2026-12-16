use std::io;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::Result;
use chrono::Utc;
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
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
    Block, Borders, Cell, List, ListItem, ListState, Paragraph, Row, Table, Wrap,
};
use throbber_widgets_tui::{CLOCK, Throbber, ThrobberState, WhichUse};
use tokio::sync::mpsc;
use tui_popup::Popup;

use crate::cloud::{
    BILLING_WARNING, CloudInstanceState, CloudStateStore, build_vultr_provider,
    cloud_create_with_provider, cloud_destroy_with_provider, cloud_recreate_with_provider,
};
use crate::config::{Config, ProfileConfig};
use crate::health::{check_health, sanitize_text};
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
    Cloud,
    Tunnels,
    Logs,
}

impl FocusPanel {
    fn next(self) -> Self {
        match self {
            FocusPanel::Profiles => FocusPanel::Cloud,
            FocusPanel::Cloud => FocusPanel::Tunnels,
            FocusPanel::Tunnels => FocusPanel::Logs,
            FocusPanel::Logs => FocusPanel::Profiles,
        }
    }

    fn prev(self) -> Self {
        match self {
            FocusPanel::Profiles => FocusPanel::Logs,
            FocusPanel::Cloud => FocusPanel::Profiles,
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
            LogLevelFilter::Info => upper.contains("INFO") || upper.contains("WARN") || upper.contains("ERROR"),
            LogLevelFilter::Warn => upper.contains("WARN") || upper.contains("ERROR"),
            LogLevelFilter::Error => upper.contains("ERROR"),
        }
    }
}

#[derive(Debug, Clone)]
enum ModalKind {
    ConfirmDestroy { profile: String, instance_id: Option<String> },
    ConfirmCreate { profile: String, exists: bool },
    ConfirmQuit { active_count: usize },
    Help,
    Error { title: String, body: String },
    ProfileDetail { profile: String },
}

enum TuiEvent {
    Progress(String),
    OpFinished {
        ok_msg: Option<String>,
        err_msg: Option<String>,
        refresh: bool,
    },
}

struct ProfileView {
    name: String,
    config: ProfileConfig,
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
    app.push_app_log("Interfaz TUI iniciada. Presiona '?' para ver atajos.");

    let refresh_interval = Duration::from_secs(app.refresh_secs);
    let mut last_refresh = Instant::now();
    let mut last_tick = Instant::now();

    loop {
        while let Ok(ev) = rx.try_recv() {
            match ev {
                TuiEvent::Progress(msg) => {
                    app.busy_label = Some(msg.clone());
                    app.push_app_log(msg);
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

        terminal.draw(|frame| draw_ui(frame, &mut app))?;

        if event::poll(Duration::from_millis(80))?
            && let Event::Key(key) = event::read()?
            && key.kind == KeyEventKind::Press
        {
            if handle_key(&mut app, key.code, key.modifiers) {
                break;
            }
        }
    }

    Ok(())
}

/// Returns `true` when the application should quit.
fn handle_key(app: &mut AppState, code: KeyCode, modifiers: KeyModifiers) -> bool {
    if code == KeyCode::Char('c') && modifiers.contains(KeyModifiers::CONTROL) {
        return true;
    }

    if app.searching_logs {
        match code {
            KeyCode::Esc | KeyCode::Enter => {
                app.searching_logs = false;
            }
            KeyCode::Backspace => {
                app.log_search.pop();
            }
            KeyCode::Char(ch) => {
                app.log_search.push(ch);
            }
            _ => {}
        }
        return false;
    }

    if let Some(modal) = app.modal.clone() {
        match modal {
            ModalKind::ConfirmDestroy { profile, .. } => match code {
                KeyCode::Enter | KeyCode::Char('y') | KeyCode::Char('s') => {
                    app.modal = None;
                    spawn_destroy_task(app, profile);
                }
                KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('q') => {
                    app.modal = None;
                }
                _ => {}
            },
            ModalKind::ConfirmCreate { profile, exists } => match code {
                KeyCode::Enter | KeyCode::Char('y') | KeyCode::Char('s') => {
                    app.modal = None;
                    spawn_create_task(app, profile, exists);
                }
                KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('q') => {
                    app.modal = None;
                }
                _ => {}
            },
            ModalKind::ConfirmQuit { .. } => match code {
                KeyCode::Enter | KeyCode::Char('y') | KeyCode::Char('q') => {
                    return true;
                }
                KeyCode::Esc | KeyCode::Char('n') => {
                    app.modal = None;
                }
                _ => {}
            },
            ModalKind::Help | ModalKind::Error { .. } | ModalKind::ProfileDetail { .. } => {
                if matches!(
                    code,
                    KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q') | KeyCode::Char('?')
                ) {
                    app.modal = None;
                }
            }
        }
        return false;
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
        KeyCode::Tab => {
            app.focus = app.focus.next();
        }
        KeyCode::BackTab => {
            app.focus = app.focus.prev();
        }
        KeyCode::Up | KeyCode::Char('k') => match app.focus {
            FocusPanel::Logs => {
                app.log_scroll = app.log_scroll.saturating_add(1);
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
                app.log_scroll = app.log_scroll.saturating_sub(1);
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
            app.push_app_log("Estado refrescado.");
        }
        KeyCode::Char('s') => {
            if let Some(name) = app.selected_profile_name().map(str::to_string) {
                spawn_start_tunnel_task(app, name);
            }
        }
        KeyCode::Char('x') => {
            if let Some(name) = app.selected_profile_name().map(str::to_string) {
                spawn_stop_tunnel_task(app, name);
            }
        }
        KeyCode::Char('h') => {
            if let Some(view) = app.selected_profile() {
                spawn_health_task(app, view.name.clone(), view.config.effective_health_url());
            }
        }
        KeyCode::Char('c') => {
            if let Some(view) = app.selected_profile() {
                if app.cfg.cloud.is_none() {
                    app.modal = Some(ModalKind::Error {
                        title: "Cloud no configurado".to_string(),
                        body: "Agrega la sección [cloud] en tether.toml para crear o recrear instancias.".to_string(),
                    });
                } else {
                    app.modal = Some(ModalKind::ConfirmCreate {
                        profile: view.name.clone(),
                        exists: view.cloud.is_some(),
                    });
                }
            }
        }
        KeyCode::Char('d') => {
            if let Some(view) = app.selected_profile() {
                if view.cloud.is_none() {
                    app.modal = Some(ModalKind::Error {
                        title: "Sin instancia cloud".to_string(),
                        body: format!("El perfil '{}' no tiene instancia cloud registrada.", view.name),
                    });
                } else {
                    app.modal = Some(ModalKind::ConfirmDestroy {
                        profile: view.name.clone(),
                        instance_id: view.cloud.as_ref().map(|c| c.instance_id.clone()),
                    });
                }
            }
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
        KeyCode::Char('?') => {
            app.modal = Some(ModalKind::Help);
        }
        _ => {}
    }

    false
}

fn spawn_start_tunnel_task(app: &mut AppState, profile: String) {
    if app.busy_label.is_some() {
        return;
    }
    app.busy_label = Some(format!("Iniciando túnel '{profile}'..."));
    let cfg_path = app.config_path.clone();
    let tx = app.tx.clone();
    tokio::spawn(async move {
        let res = tokio::task::spawn_blocking(move || spawn_detached_supervisor(&cfg_path, &profile)).await;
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
            Constraint::Min(12),
            Constraint::Length(9),
            Constraint::Length(1),
        ])
        .split(frame.area());

    draw_top_bar(frame, app, root[0]);

    let main_cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Length(28), Constraint::Min(40)])
        .split(root[1]);

    draw_profiles_panel(frame, app, main_cols[0]);

    let right_rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(8), Constraint::Min(6)])
        .split(main_cols[1]);

    draw_cloud_panel(frame, app, right_rows[0]);
    draw_tunnels_panel(frame, app, right_rows[1]);
    draw_logs_panel(frame, app, root[2]);
    draw_bottom_bar(frame, app, root[3]);

    if let Some(modal) = app.modal.clone() {
        draw_modal(frame, app, &modal);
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
                Some(h) if h.reachable => (
                    format!("WARN {}", h.http_status.unwrap_or(0)),
                    Color::Yellow,
                ),
                Some(_) => ("ERR".to_string(), Color::Red),
                None => ("SIN SONDA".to_string(), Color::DarkGray),
            };
            (p.name.as_str(), ttl, hl, hc)
        }
        None => ("-", "-".to_string(), "-".to_string(), Color::DarkGray),
    };

    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Min(40), Constraint::Length(36)])
        .split(area);

    let line = Line::from(vec![
        Span::styled(
            " tetherctl ",
            Style::default()
                .fg(Color::Black)
                .bg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(format!(
            "  Perfil: {active_name} | {utc_str} | Costo acum.: ${total_cost:.4} | TTL: {ttl_str} | Salud: "
        )),
        Span::styled(
            format!(" {health_label} "),
            Style::default().fg(Color::Black).bg(health_color).add_modifier(Modifier::BOLD),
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
        frame.render_widget(
            Paragraph::new(format!("Refresco: {}s | Listo", app.refresh_secs))
                .style(Style::default().fg(Color::DarkGray)),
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
                Span::styled(format!("[{tag}] "), Style::default().fg(color).add_modifier(Modifier::BOLD)),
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

fn draw_cloud_panel(frame: &mut ratatui::Frame, app: &AppState, area: Rect) {
    let now = Utc::now();
    let lines = match app.selected_profile() {
        Some(p) => match &p.cloud {
            Some(c) => vec![
                Line::from(format!(
                    "ID: {}  |  IP: {}  |  Región: {}  |  Plan: {}",
                    c.instance_id, c.ip, c.region, c.plan
                )),
                Line::from(format!(
                    "Estado: {}  |  Uptime: {}  |  TTL restante: {}  |  Modo: {}",
                    c.status,
                    format_duration(c.uptime_secs(now)),
                    c.format_ttl_remaining(now),
                    if c.is_persistent() { "persistente" } else { "efímero" }
                )),
                Line::from(format!(
                    "Tarifa: ${:.4}/h  |  Costo estimado: ${:.4} USD  |  Puerto túnel: {}",
                    c.hourly_rate_usd,
                    c.estimated_cost_usd(now),
                    c.tunnel_port
                )),
                Line::from(Span::styled(
                    BILLING_WARNING,
                    Style::default().fg(Color::Yellow),
                )),
            ],
            None => vec![
                Line::from(format!(
                    "Perfil '{}' sin instancia cloud activa (modo: {}, host SSH: {}).",
                    p.name,
                    p.config.lifecycle_mode_label(),
                    p.config.ssh_host
                )),
                Line::from("Presiona 'c' para crear/aprovisionar una instancia en Vultr."),
                Line::from(Span::styled(
                    BILLING_WARNING,
                    Style::default().fg(Color::DarkGray),
                )),
            ],
        },
        None => vec![Line::from("No hay perfiles cargados en tether.toml.")],
    };

    let widget = Paragraph::new(lines).wrap(Wrap { trim: true }).block(
        Block::default()
            .borders(Borders::ALL)
            .border_style(panel_border_style(app.focus == FocusPanel::Cloud))
            .title(" Instancia Cloud "),
    );
    frame.render_widget(widget, area);
}

fn draw_tunnels_panel(frame: &mut ratatui::Frame, app: &AppState, area: Rect) {
    let now = Utc::now();
    let header = Row::new([
        "PROFILE",
        "MODE",
        "LOCAL_BIND",
        "REMOTE_BIND",
        "PID",
        "STATE",
        "LAST_HEALTH",
        "HTTP_STATUS",
        "UPTIME",
    ])
    .style(Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD));

    let rows = app.profiles.iter().map(|p| {
        let st = &p.runtime;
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
            Constraint::Length(15),
            Constraint::Length(8),
            Constraint::Length(17),
            Constraint::Length(17),
            Constraint::Length(8),
            Constraint::Length(13),
            Constraint::Length(11),
            Constraint::Length(12),
            Constraint::Min(10),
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
        format!(" | Filtro texto: '{}'", app.log_search)
    } else {
        String::new()
    };
    let title = format!(
        " Logs [Nivel: {}]{search_part} ",
        app.log_filter.label()
    );

    let paragraph = Paragraph::new(lines).block(
        Block::default()
            .borders(Borders::ALL)
            .border_style(panel_border_style(app.focus == FocusPanel::Logs))
            .title(title),
    );
    frame.render_widget(paragraph, area);
}

fn draw_bottom_bar(frame: &mut ratatui::Frame, app: &AppState, area: Rect) {
    let text = if app.searching_logs {
        " Escribiendo búsqueda en logs — [Enter/Esc] Terminar búsqueda | [Backspace] Borrar"
    } else {
        " [Tab] Panel  [↑/↓ j/k] Navegar  [Enter] Detalle  [s] Start  [x] Stop  [c] Crear/Recrear  [d] Destruir  [h] Health  [r] Refrescar  [l] Nivel logs  [/] Buscar  [?] Ayuda  [q] Salir"
    };
    let bar = Paragraph::new(text).style(
        Style::default()
            .fg(Color::Black)
            .bg(Color::Gray),
    );
    frame.render_widget(bar, area);
}

fn draw_modal(frame: &mut ratatui::Frame, app: &AppState, modal: &ModalKind) {
    let (title, body, style) = match modal {
        ModalKind::ConfirmDestroy {
            profile,
            instance_id,
        } => {
            let id_txt = instance_id.as_deref().unwrap_or("-");
            (
                " Confirmar destrucción cloud ",
                format!(
                    "Se detendrán los túneles activos de '{profile}' y se DESTRUIRÁ la instancia {id_txt}.\nEsta acción detiene el cobro y elimina la instancia.\n\n[Enter / y] Confirmar    [Esc / n] Cancelar"
                ),
                Style::default().fg(Color::White).bg(Color::Red),
            )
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
                    "Se va a {verb} la instancia cloud para el perfil '{profile}'.\n{BILLING_WARNING}\n\n[Enter / y] Confirmar    [Esc / n] Cancelar"
                ),
                Style::default().fg(Color::White).bg(Color::Blue),
            )
        }
        ModalKind::ConfirmQuit { active_count } => (
            " Confirmar salida ",
            format!(
                "Hay {active_count} túnel(es) activo(s) en segundo plano.\nSalir de la TUI NO detiene los túneles supervisados ni la facturación cloud.\n\n[Enter / y / q] Salir    [Esc / n] Volver"
            ),
            Style::default().fg(Color::Black).bg(Color::Yellow),
        ),
        ModalKind::Help => (
            " Ayuda — Atajos tetherctl ",
            concat!(
                "Tab / Shift+Tab : Cambiar panel activo\n",
                "↑/↓ o j/k       : Navegar perfiles o hacer scroll en logs\n",
                "Enter           : Ver detalle del perfil seleccionado\n",
                "s / x           : Iniciar / Detener túnel del perfil\n",
                "c / d           : Crear-Recrear / Destruir instancia cloud\n",
                "h / r           : Ejecutar health check / Refrescar estado\n",
                "l / Ctrl+l      : Cambiar filtro de logs / Limpiar vista\n",
                "/               : Buscar texto en logs\n",
                "q               : Salir (con confirmación si hay túneles activos)\n\n",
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
                    "Perfil: {}\nModo túnel: {} ({})\nSSH: {}@{}:{}\nLocal bind: {}\nRemote bind: {}\nHealth URL: {}\nÚltimo error: {}\n\n[Esc / Enter] Cerrar",
                    p.name,
                    p.config.mode,
                    p.config.lifecycle_mode_label(),
                    p.config.ssh_user,
                    p.config.ssh_host,
                    p.config.ssh_port,
                    p.config.local_bind,
                    p.config.remote_bind,
                    p.config.effective_health_url(),
                    err_txt
                )
            } else {
                "Perfil no encontrado.\n\n[Esc / Enter] Cerrar".to_string()
            };
            (" Detalle de perfil ", details, Style::default().fg(Color::White).bg(Color::Blue))
        }
    };

    let popup = Popup::new(body.as_str()).title(title).style(style);
    frame.render_widget(popup, frame.area());
}
