//! Terminal dashboard: shows that the server is alive, its endpoints (with a QR code for
//! the phone), sessions, live agent/human activity and logs.
use crate::App;
use crossterm::{
    event::{self, Event, KeyCode, KeyEventKind, KeyModifiers},
    execute,
    terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode},
};
use parking_lot::Mutex;
use ratatui::{
    Terminal,
    backend::CrosstermBackend,
    layout::{Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Cell, Paragraph, Row, Table, Wrap},
};
use serde_json::Value;
use std::{
    collections::VecDeque,
    io::Write,
    sync::{Arc, OnceLock},
    time::{Duration, Instant},
};

static LOGS: OnceLock<Arc<Mutex<VecDeque<String>>>> = OnceLock::new();

pub fn logs() -> Arc<Mutex<VecDeque<String>>> {
    LOGS.get_or_init(|| Arc::new(Mutex::new(VecDeque::with_capacity(500)))).clone()
}

/// tracing writer that feeds the TUI log pane instead of stderr.
#[derive(Clone)]
pub struct LogWriter;
impl Write for LogWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let s = String::from_utf8_lossy(buf);
        let l = logs();
        let mut q = l.lock();
        for line in s.lines().filter(|l| !l.trim().is_empty()) {
            if q.len() >= 500 {
                q.pop_front();
            }
            q.push_back(strip_ansi(line));
        }
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for LogWriter {
    type Writer = LogWriter;
    fn make_writer(&'a self) -> Self::Writer {
        LogWriter
    }
}

fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c == '\x1b' {
            for n in it.by_ref() {
                if n.is_ascii_alphabetic() {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

struct Ui {
    actions: VecDeque<Value>,
    state: Value,
    show_qr: bool,
    show_logs: bool,
    flash: Option<(String, Instant)>,
    pending: usize,
}

pub async fn run(app: Arc<App>, mode: String) -> anyhow::Result<()> {
    let mut events = app.mgr.bus.events.subscribe();
    let mut ui = Ui {
        actions: app.db.recent_actions(60).unwrap_or_default().into_iter().rev().collect(),
        state: app.mgr.state().await,
        show_qr: true,
        show_logs: true,
        flash: None,
        pending: 0,
    };

    enable_raw_mode()?;
    let mut out = std::io::stdout();
    execute!(out, EnterAlternateScreen)?;
    let mut term = Terminal::new(CrosstermBackend::new(out))?;
    let started = Instant::now();
    let res: anyhow::Result<()> = async {
        loop {
            // drain bus
            loop {
                match events.try_recv() {
                    Ok(v) => match v["t"].as_str() {
                        Some("state") => ui.state = (*v).clone(),
                        Some("action") => {
                            if v["phase"] == "start" {
                                ui.pending += 1;
                            } else {
                                if v["actor"] == "agent" && ui.pending > 0 {
                                    ui.pending -= 1;
                                }
                                if ui.actions.len() >= 300 {
                                    ui.actions.pop_front();
                                }
                                ui.actions.push_back((*v).clone());
                            }
                        }
                        _ => {}
                    },
                    Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_)) => continue,
                    Err(_) => break,
                }
            }
            term.draw(|f| draw(f, &app, &ui, &mode, started))?;

            if event::poll(Duration::from_millis(200))?
                && let Event::Key(k) = event::read()?
                && k.kind == KeyEventKind::Press
            {
                match k.code {
                    KeyCode::Char('q') | KeyCode::Esc => break,
                    KeyCode::Char('c') if k.modifiers.contains(KeyModifiers::CONTROL) => break,
                    KeyCode::Char('o') => {
                        open_url(&app.mirror_url());
                        ui.flash = Some(("opening mirror…".into(), Instant::now()));
                    }
                    KeyCode::Char('c') => {
                        osc52(&app.mcp_url());
                        ui.flash = Some(("MCP URL copied to clipboard".into(), Instant::now()));
                    }
                    KeyCode::Char('m') => {
                        osc52(&app.mirror_url());
                        ui.flash = Some(("mirror URL copied to clipboard".into(), Instant::now()));
                    }
                    KeyCode::Char('r') => ui.show_qr = !ui.show_qr,
                    KeyCode::Char('l') => ui.show_logs = !ui.show_logs,
                    KeyCode::Char('n') => {
                        let m = app.mgr.clone();
                        tokio::spawn(async move {
                            if let Err(e) = m.create_session(None, false, None, None, vec![]).await {
                                tracing::error!("new session: {e:#}");
                            }
                        });
                        ui.flash = Some(("starting a new session…".into(), Instant::now()));
                    }
                    KeyCode::Char('i') => {
                        let m = app.mgr.clone();
                        tokio::spawn(async move {
                            if let Err(e) = m.create_session(None, true, None, None, vec![]).await {
                                tracing::error!("incognito session: {e:#}");
                            }
                        });
                        ui.flash = Some(("starting an incognito session…".into(), Instant::now()));
                    }
                    KeyCode::Char('h') => {
                        for s in app.mgr.sessions() {
                            app.mgr.release_if_idle(&s, true).await;
                        }
                        ui.flash = Some(("control handed back to the agent".into(), Instant::now()));
                    }
                    _ => {}
                }
            }
        }
        Ok(())
    }
    .await;
    disable_raw_mode()?;
    execute!(term.backend_mut(), LeaveAlternateScreen)?;
    term.show_cursor()?;
    res
}

fn draw(f: &mut ratatui::Frame, app: &App, ui: &Ui, mode: &str, started: Instant) {
    let area = f.area();
    let qr_h = if ui.show_qr { qr_lines(&app.mirror_url()) as u16 + 2 } else { 0 };
    let top_h = if qr_h > 9 && qr_h <= area.height.saturating_sub(12) { qr_h } else { 9 };
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(1), Constraint::Length(top_h), Constraint::Min(6), Constraint::Length(1)])
        .split(area);

    // header
    let up = started.elapsed().as_secs();
    let spin = ["◐", "◓", "◑", "◒"][((started.elapsed().as_millis() / 250) % 4) as usize];
    let busy = if ui.pending > 0 { format!("  {spin} agent working") } else { String::new() };
    let header = Line::from(vec![
        Span::styled(" browser-use-mcp ", Style::default().fg(Color::Black).bg(Color::Cyan).add_modifier(Modifier::BOLD)),
        Span::raw(format!(" v{} ", env!("CARGO_PKG_VERSION"))),
        Span::styled("● running", Style::default().fg(Color::Green).add_modifier(Modifier::BOLD)),
        Span::raw(format!("  uptime {:02}:{:02}:{:02}  mode {mode}", up / 3600, up / 60 % 60, up % 60)),
        Span::styled(busy, Style::default().fg(Color::Yellow)),
    ]);
    f.render_widget(Paragraph::new(header), rows[0]);

    // endpoints + QR
    let top = Layout::default()
        .direction(Direction::Horizontal)
        .constraints(if ui.show_qr { vec![Constraint::Min(40), Constraint::Length((qr_w(&app.mirror_url()) + 2).max(24))] } else { vec![Constraint::Min(40)] })
        .split(rows[1]);
    let k = |s: &'static str| Span::styled(format!("{s:<9}"), Style::default().fg(Color::DarkGray));
    let tunnel = if app.base().contains("trycloudflare.com") || app.base().starts_with("https://") { app.base() } else { "off  (run with --tunnel)".into() };
    let chrome = if crate::chrome::is_embedded() { "built-in (embedded in binary)" } else { "auto-download / --chrome" };
    let info = vec![
        Line::from(vec![k("Mirror"), Span::styled(app.mirror_url(), Style::default().fg(Color::Cyan))]),
        Line::from(vec![k("MCP"), Span::raw(if mode == "stdio" { "stdio".to_string() } else { app.mcp_url() })]),
        Line::from(vec![k("Tunnel"), Span::raw(tunnel)]),
        Line::from(vec![k("Chrome"), Span::raw(chrome)]),
        Line::from(vec![k("Data"), Span::raw(app.cfg.data_dir.display().to_string())]),
        Line::from(vec![k("Takeover"), Span::raw(format!("touch the mirror; auto hand-back after {:.0}s idle", app.cfg.idle_release.as_secs_f32()))]),
        Line::from(vec![k("Connect"), Span::styled(
            if mode == "stdio" { "browser-use-mcp install <agent>   (list: browser-use-mcp agents)".to_string() }
            else { format!("browser-use-mcp install <agent> --url {}/mcp{}", app.base(), app.cfg.token.as_ref().map(|t| format!(" --token {t}")).unwrap_or_default()) },
            Style::default().fg(Color::Yellow))]),
        Line::from(match &ui.flash {
            Some((m, t)) if t.elapsed() < Duration::from_secs(3) => Span::styled(format!("» {m}"), Style::default().fg(Color::Yellow)),
            _ => Span::raw(""),
        }),
    ];
    f.render_widget(Paragraph::new(info).block(Block::default().borders(Borders::ALL).title(" Endpoints ")).wrap(Wrap { trim: true }), top[0]);
    if ui.show_qr && top.len() > 1 {
        f.render_widget(qr(&app.mirror_url(), top[1]), top[1]);
    }

    // sessions | activity
    let mid = Layout::default()
        .direction(Direction::Vertical)
        .constraints(if ui.show_logs { vec![Constraint::Percentage(30), Constraint::Percentage(45), Constraint::Percentage(25)] } else { vec![Constraint::Percentage(35), Constraint::Percentage(65)] })
        .split(rows[2]);

    let cur = ui.state["current_session"].as_str().unwrap_or("");
    let srows: Vec<Row> = ui.state["sessions"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|s| {
            let human = s["human"].as_bool().unwrap_or(false);
            let tabs = s["tabs"].as_array().map(|a| a.len()).unwrap_or(0);
            let ct = s["current_tab"].as_str().unwrap_or("");
            let url = s["tabs"].as_array().and_then(|a| a.iter().find(|t| t["id"] == ct)).and_then(|t| t["url"].as_str()).unwrap_or("");
            let id = s["id"].as_str().unwrap_or("");
            Row::new(vec![
                Cell::from(format!("{}{id}", if id == cur { "▶ " } else { "  " })),
                Cell::from(s["profile"].as_str().unwrap_or("").to_string()),
                Cell::from(if s["incognito"].as_bool().unwrap_or(false) { "incognito" } else { "persistent" }),
                Cell::from(Span::styled(if human { "🧑 you" } else { "🤖 agent" }, Style::default().fg(if human { Color::Magenta } else { Color::Green }))),
                Cell::from(tabs.to_string()),
                Cell::from(url.to_string()),
            ])
        })
        .collect();
    let empty = srows.is_empty();
    let table = Table::new(
        srows,
        [Constraint::Length(13), Constraint::Length(12), Constraint::Length(11), Constraint::Length(9), Constraint::Length(5), Constraint::Min(10)],
    )
    .header(Row::new(vec!["session", "profile", "mode", "control", "tabs", "url"]).style(Style::default().fg(Color::DarkGray)))
    .block(Block::default().borders(Borders::ALL).title(if empty { " Sessions — none yet (agent creates one on first tool call, or press n) " } else { " Sessions " }));
    f.render_widget(table, mid[0]);

    let h = mid[1].height.saturating_sub(2) as usize;
    let lines: Vec<Line> = ui
        .actions
        .iter()
        .rev()
        .take(h)
        .map(|a| {
            let t = chrono::DateTime::from_timestamp_millis(a["ts"].as_i64().unwrap_or(0))
                .map(|d| d.with_timezone(&chrono::Local).format("%H:%M:%S").to_string())
                .unwrap_or_default();
            let actor = a["actor"].as_str().unwrap_or("");
            let (icon, col) = match actor {
                "agent" => ("🤖", Color::Green),
                "human" => ("🧑", Color::Magenta),
                _ => ("⚙ ", Color::DarkGray),
            };
            let ok = a["ok"].as_bool().unwrap_or(true);
            let args = a["args"].to_string();
            let args = if args == "{}" || args == "null" { String::new() } else { args.chars().take(70).collect() };
            Line::from(vec![
                Span::styled(format!("{t} "), Style::default().fg(Color::DarkGray)),
                Span::raw(format!("{icon} ")),
                Span::styled(format!("{:<16}", a["tool"].as_str().unwrap_or("")), Style::default().fg(col).add_modifier(Modifier::BOLD)),
                Span::styled(if ok { "✓ " } else { "✗ " }, Style::default().fg(if ok { Color::Green } else { Color::Red })),
                Span::raw(format!("{:>5}ms ", a["ms"].as_i64().unwrap_or(0))),
                Span::styled(args, Style::default().fg(Color::Gray)),
                Span::raw("  "),
                Span::styled(a["summary"].as_str().unwrap_or("").chars().take(80).collect::<String>(), Style::default().fg(Color::DarkGray)),
            ])
        })
        .collect();
    f.render_widget(
        Paragraph::new(if lines.is_empty() { vec![Line::from("  waiting for the first agent action…")] } else { lines })
            .block(Block::default().borders(Borders::ALL).title(" Activity (newest first) ")),
        mid[1],
    );

    if ui.show_logs && mid.len() > 2 {
        let h = mid[2].height.saturating_sub(2) as usize;
        let l = logs();
        let q = l.lock();
        let lines: Vec<Line> = q.iter().rev().take(h).rev().map(|s| Line::from(Span::styled(s.clone(), Style::default().fg(Color::Gray)))).collect();
        f.render_widget(Paragraph::new(lines).block(Block::default().borders(Borders::ALL).title(" Logs ")), mid[2]);
    }

    let keys = " q quit · o open mirror · c copy MCP URL · m copy mirror URL · r QR · n new session · i incognito · h hand back · l logs ";
    f.render_widget(Paragraph::new(Span::styled(keys, Style::default().fg(Color::Black).bg(Color::DarkGray))), rows[3]);
}

fn qr_text(url: &str) -> String {
    qrcode::QrCode::with_error_correction_level(url.as_bytes(), qrcode::EcLevel::L)
        .map(|c| {
            c.render::<qrcode::render::unicode::Dense1x2>()
                .dark_color(qrcode::render::unicode::Dense1x2::Light)
                .light_color(qrcode::render::unicode::Dense1x2::Dark)
                .quiet_zone(true)
                .build()
        })
        .unwrap_or_default()
}
fn qr_lines(url: &str) -> usize {
    qr_text(url).lines().count()
}
fn qr_w(url: &str) -> u16 {
    qr_text(url).lines().next().map(|l| l.chars().count() as u16).unwrap_or(20)
}

fn qr(url: &str, area: Rect) -> Paragraph<'static> {
    let local = url.contains("://127.0.0.1") || url.contains("://localhost");
    let block = Block::default().borders(Borders::ALL).title(if local { " Scan (needs LAN/--tunnel) " } else { " Scan → mirror " });
    let s = qr_text(url);
    if s.is_empty() {
        return Paragraph::new("QR unavailable").block(block);
    }
    let lines: Vec<Line> = s.lines().map(|l| Line::from(l.to_string())).collect();
    if lines.len() as u16 > area.height.saturating_sub(2) {
        return Paragraph::new(vec![Line::from(""), Line::from(" terminal too small for QR"), Line::from(" (resize, or press r)")]).block(block);
    }
    Paragraph::new(lines).style(Style::default().fg(Color::White).bg(Color::Black)).block(block)
}

fn osc52(text: &str) {
    use base64::Engine;
    let b = base64::engine::general_purpose::STANDARD.encode(text);
    let mut o = std::io::stdout();
    let _ = write!(o, "\x1b]52;c;{b}\x07");
    let _ = o.flush();
}

fn open_url(url: &str) {
    let r = if cfg!(target_os = "macos") {
        std::process::Command::new("open").arg(url).spawn()
    } else if cfg!(windows) {
        std::process::Command::new("cmd").args(["/C", "start", "", url]).spawn()
    } else {
        std::process::Command::new("xdg-open").arg(url).spawn()
    };
    if let Err(e) = r {
        tracing::warn!("could not open browser: {e}");
    }
}
