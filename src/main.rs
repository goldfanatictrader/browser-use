//! browser-use-mcp — browser-use MCP server with built-in Chrome, live mirror and seamless takeover.
mod chrome;
mod control;
mod db;
mod input;
mod js;
mod manager;
mod mcp;
mod mirror;
mod tablog;
mod tunnel;
mod devtools;
mod extensions;
mod emulate;
mod traces;
mod tui;
mod setup;

use anyhow::{Context, Result};
use axum::{
    extract::{Query, Request, State},
    http::StatusCode,
    middleware::Next,
    response::Response,
};
use clap::Parser;
use rmcp::{
    ServiceExt,
    transport::{
        StreamableHttpServerConfig, StreamableHttpService, stdio, streamable_http_server::session::local::LocalSessionManager,
    },
};
use std::{collections::HashMap, net::SocketAddr, path::PathBuf, sync::Arc, time::Duration};

#[derive(clap::Subcommand, Debug)]
enum Cmd {
    /// Add this server to an agent's MCP config (Claude, ChatGPT, Codex, Cursor, VS Code, …)
    Install(SetupArgs),
    /// Print the MCP config for an agent without changing anything
    Config(SetupArgs),
    /// List supported agents and which ones are installed here
    Agents,
}

#[derive(clap::Args, Debug)]
struct SetupArgs {
    /// claude-code, claude-desktop, claude-web, chatgpt, codex, cursor, windsurf, vscode, cline, gemini, zed — or `all`
    agent: Option<String>,
    /// Connect to a running server instead of launching one: https://HOST/mcp (or http://127.0.0.1:7878/mcp)
    #[arg(long)]
    url: Option<String>,
    /// Token of that server (Bearer header, or ?token= for ChatGPT/claude.ai)
    #[arg(long = "token")]
    token: Option<String>,
    /// Server name shown in the agent
    #[arg(long, default_value = "browser")]
    name: String,
    /// Extra flags for locally launched servers, after `--` (e.g. -- --headed)
    #[arg(last = true)]
    server_args: Vec<String>,
}

#[derive(Parser, Debug)]
#[command(name = "browser-use-mcp", version, about = "Browser-use MCP server with built-in Chrome, live mirror and seamless human takeover")]
struct Cli {
    #[command(subcommand)]
    cmd: Option<Cmd>,
    /// Remote mode: serve MCP over Streamable HTTP at <ADDR>/mcp (mirror on the same port). Example: 0.0.0.0:7878
    #[arg(long, env = "BUM_HTTP")]
    http: Option<String>,
    /// Mirror address in local (stdio) mode.
    #[arg(long, env = "BUM_MIRROR", default_value = "127.0.0.1:7878")]
    mirror: String,
    /// Access token for /mcp (Bearer or ?token=) and the mirror. Generated automatically in remote mode if omitted.
    #[arg(long, env = "BUM_TOKEN")]
    token: Option<String>,
    /// Public base URL shown in mirror links (e.g. https://browser.example.com).
    #[arg(long, env = "BUM_PUBLIC_URL")]
    public_url: Option<String>,
    /// Data directory (profiles, built-in Chrome, SQLite).
    #[arg(long, env = "BUM_DATA_DIR")]
    data_dir: Option<PathBuf>,
    /// Override the Chrome executable (development only; release builds use the built-in Chrome).
    #[arg(long, env = "BUM_CHROME", hide = true)]
    chrome: Option<PathBuf>,
    /// Show a real Chrome window (default: headless; the mirror is the window).
    #[arg(long, env = "BUM_HEADED")]
    headed: bool,
    /// Disable the Chrome sandbox (auto-enabled when running as root, e.g. Docker/VPS).
    #[arg(long, env = "BUM_NO_SANDBOX")]
    no_sandbox: bool,
    /// Browser viewport, WIDTHxHEIGHT.
    #[arg(long, env = "BUM_WINDOW", default_value = "1280x800")]
    window: String,
    /// Seconds of human inactivity before control returns to the agent.
    #[arg(long, env = "BUM_IDLE_RELEASE", default_value_t = 4.0)]
    idle_release: f64,
    /// Screencast JPEG quality (1-100).
    #[arg(long, env = "BUM_JPEG_QUALITY", default_value_t = 70)]
    jpeg_quality: i64,
    /// Expose mirror + /mcp through a built-in Cloudflare quick tunnel (https://*.trycloudflare.com).
    #[arg(long, env = "BUM_TUNNEL")]
    tunnel: bool,
    /// Run a named Cloudflare tunnel with this token (route its hostname to http://127.0.0.1:<port>).
    #[arg(long, env = "BUM_TUNNEL_TOKEN")]
    tunnel_token: Option<String>,
    /// Force MCP over stdio even when started from a terminal.
    #[arg(long)]
    stdio: bool,
    /// Disable the terminal dashboard.
    #[arg(long, env = "BUM_NO_TUI")]
    no_tui: bool,
    /// Do not reopen persistent sessions from the previous run.
    #[arg(long)]
    no_restore: bool,
    /// Extract/download the built-in Chrome and exit.
    #[arg(long)]
    install_chrome: bool,
}

pub struct Config {
    pub data_dir: PathBuf,
    pub chrome: Option<PathBuf>,
    pub headed: bool,
    pub no_sandbox: bool,
    pub window: (u32, u32),
    pub idle_release: Duration,
    pub jpeg_quality: i64,
    pub token: Option<String>,
}

pub struct App {
    pub cfg: Arc<Config>,
    pub db: db::Db,
    pub mgr: Arc<manager::Manager>,
    pub traces: traces::Traces,
    mirror_base: parking_lot::RwLock<String>,
}

impl App {
    pub fn base(&self) -> String {
        self.mirror_base.read().clone()
    }
    pub fn set_public_base(&self, url: &str) {
        *self.mirror_base.write() = url.trim_end_matches('/').to_string();
    }
    pub fn file_url(&self, name: &str) -> String {
        match &self.cfg.token {
            Some(t) => format!("{}/files/{name}?token={t}", self.base()),
            None => format!("{}/files/{name}", self.base()),
        }
    }
    pub async fn profile_or_current(&self, p: Option<String>) -> String {
        if let Some(p) = p {
            return p;
        }
        match self.mgr.current_session_id().and_then(|id| self.mgr.session(&id)) {
            Some(s) if !s.incognito => s.profile.clone(),
            _ => "default".into(),
        }
    }
    pub fn mcp_url(&self) -> String {
        match &self.cfg.token {
            Some(t) => format!("{}/mcp?token={t}", self.base()),
            None => format!("{}/mcp", self.base()),
        }
    }
    pub fn mirror_url(&self) -> String {
        match &self.cfg.token {
            Some(t) => format!("{}/?token={t}", self.base()),
            None => format!("{}/", self.base()),
        }
    }
}

fn running_as_root() -> bool {
    #[cfg(target_os = "linux")]
    {
        if let Ok(s) = std::fs::read_to_string("/proc/self/status") {
            return s.lines().any(|l| l.starts_with("Uid:") && l.split_whitespace().nth(1) == Some("0"));
        }
    }
    false
}

/// Best-effort LAN address (no packet is sent) so phones on the same Wi-Fi can open the mirror.
fn lan_ip() -> Option<String> {
    let s = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect("8.8.8.8:80").ok()?;
    Some(s.local_addr().ok()?.ip().to_string())
}

fn random_token() -> String {
    use rand::Rng;
    const A: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789";
    let mut r = rand::rng();
    (0..32).map(|_| A[r.random_range(0..A.len())] as char).collect()
}

async fn mcp_auth(State(app): State<Arc<App>>, Query(q): Query<HashMap<String, String>>, req: Request, next: Next) -> Result<Response, StatusCode> {
    if mirror::authorized(&app, req.headers(), &q) {
        Ok(next.run(req).await)
    } else {
        Err(StatusCode::UNAUTHORIZED)
    }
}

fn run_setup(cmd: Cmd) -> Result<()> {
    let a = match cmd {
        Cmd::Agents => {
            print!("{}", setup::list());
            return Ok(());
        }
        Cmd::Install(a) | Cmd::Config(a) if a.agent.is_none() => {
            print!("{}", setup::list());
            return Ok(());
        }
        Cmd::Install(a) => (true, a),
        Cmd::Config(a) => (false, a),
    };
    let (write, a) = a;
    let exe = chrome::canon(&std::env::current_exe()?).unwrap_or(std::env::current_exe()?).to_string_lossy().to_string();
    let t = setup::Target { name: a.name, url: a.url, token: a.token, exe, args: a.server_args };
    let agent = a.agent.unwrap();
    let agents: Vec<&str> = if agent == "all" {
        setup::CLIENTS.iter().map(|(k, _)| *k).filter(|k| !matches!(*k, "chatgpt" | "claude-web") && setup::detected(k)).collect()
    } else if setup::CLIENTS.iter().any(|(k, _)| *k == agent) {
        vec![agent.as_str()]
    } else {
        anyhow::bail!("unknown agent `{agent}`\n\n{}", setup::list());
    };
    if agents.is_empty() {
        println!("No supported agents found on this machine.\n\n{}", setup::list());
    }
    for ag in agents {
        let r = if write { setup::install(ag, &t) } else { setup::snippet(ag, &t) };
        match r {
            Ok(s) => println!("{s}\n"),
            Err(e) => eprintln!("✗ {ag}: {e:#}\n"),
        }
    }
    Ok(())
}

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).expect("sigterm");
        let mut hup = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::hangup()).expect("sighup");
        tokio::select! { _ = tokio::signal::ctrl_c() => {}, _ = term.recv() => {}, _ = hup.recv() => {} }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

async fn bind_mirror(addr: &str) -> Result<tokio::net::TcpListener> {
    let base: SocketAddr = addr.parse().context("--mirror must be host:port")?;
    for i in 0..20u16 {
        let a = SocketAddr::new(base.ip(), base.port() + i);
        if let Ok(l) = tokio::net::TcpListener::bind(a).await {
            return Ok(l);
        }
    }
    anyhow::bail!("no free port near {addr}")
}

#[tokio::main]
async fn main() -> Result<()> {
    use std::io::IsTerminal;
    let _ = rustls::crypto::ring::default_provider().install_default();
    let mut cli = Cli::parse();
    if let Some(cmd) = cli.cmd.take() {
        return run_setup(cmd);
    }
    let interactive = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
    // Started by hand in a terminal → there is no MCP client on stdio: serve MCP over local HTTP instead.
    if interactive && cli.http.is_none() && !cli.stdio && !cli.install_chrome {
        cli.http = Some(cli.mirror.clone());
    }
    let tui = interactive && !cli.no_tui && !cli.stdio && !cli.install_chrome;
    let filter = || tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info,chromiumoxide=off,rmcp=warn".into());
    if tui {
        tracing_subscriber::fmt().with_writer(tui::LogWriter).with_ansi(false).with_target(false).with_env_filter(filter()).init();
    } else {
        tracing_subscriber::fmt().with_writer(std::io::stderr).with_env_filter(filter()).init();
    }
    let local_http = cli.http.is_some() && cli.token.is_none() && !cli.tunnel && cli.tunnel_token.is_none()
        && cli.http.as_deref().map(|a| a.starts_with("127.0.0.1") || a.starts_with("localhost")).unwrap_or(false);

    let data_dir = cli.data_dir.clone().unwrap_or_else(|| dirs::data_dir().unwrap_or_else(std::env::temp_dir).join("browser-use-mcp"));
    std::fs::create_dir_all(&data_dir)?;
    let data_dir = chrome::canon(&data_dir).unwrap_or(data_dir);

    if cli.install_chrome {
        let p = chrome::resolve(&data_dir, cli.chrome.clone()).await?;
        println!("{}", p.display());
        return Ok(());
    }

    let (w, h) = cli
        .window
        .split_once('x')
        .and_then(|(a, b)| Some((a.parse().ok()?, b.parse().ok()?)))
        .context("--window must look like 1280x800")?;
    let public = (cli.http.is_some() && !local_http) || cli.tunnel || cli.tunnel_token.is_some();
    let token = match &cli.token {
        Some(t) => Some(t.clone()),
        None if public => Some(random_token()),
        None => None,
    };
    let cfg = Arc::new(Config {
        data_dir: data_dir.clone(),
        chrome: cli.chrome.clone(),
        headed: cli.headed,
        no_sandbox: cli.no_sandbox || running_as_root(),
        window: (w, h),
        idle_release: Duration::from_secs_f64(cli.idle_release.max(0.5)),
        jpeg_quality: cli.jpeg_quality.clamp(1, 100),
        token: token.clone(),
    });
    let db = db::Db::open(&data_dir.join("state.db"))?;
    let mgr = manager::Manager::new(cfg.clone(), db.clone(), manager::Bus::new());
    mgr.spawn_tickers();

    let listener = match &cli.http {
        Some(a) if local_http => bind_mirror(a).await?,
        Some(a) => tokio::net::TcpListener::bind(a).await.with_context(|| format!("bind {a}"))?,
        None => bind_mirror(&cli.mirror).await?,
    };
    let local = listener.local_addr()?;
    let host = if local.ip().is_unspecified() { lan_ip().unwrap_or_else(|| "127.0.0.1".into()) } else { local.ip().to_string() };
    let mirror_base = cli.public_url.clone().map(|u| u.trim_end_matches('/').to_string()).unwrap_or(format!("http://{host}:{}", local.port()));
    let app = Arc::new(App { cfg: cfg.clone(), db, mgr: mgr.clone(), traces: Default::default(), mirror_base: parking_lot::RwLock::new(mirror_base) });

    if !cli.no_restore {
        let m = mgr.clone();
        tokio::spawn(async move {
            if let Err(e) = m.restore().await {
                tracing::warn!("restore failed: {e:#}");
            }
        });
    }

    let mut router = mirror::router(app.clone()).merge(devtools::router(app.clone()));
    let tunneled = cli.tunnel || cli.tunnel_token.is_some();
    if cli.http.is_some() || tunneled {
        let a2 = app.clone();
        let svc = StreamableHttpService::new(
            move || Ok(mcp::BrowserMcp::new(a2.clone())),
            Arc::new(LocalSessionManager::default()),
            StreamableHttpServerConfig::default().disable_allowed_hosts(),
        );
        let mcp_router = axum::Router::new()
            .nest_service("/mcp", svc)
            .layer(axum::middleware::from_fn_with_state(app.clone(), mcp_auth));
        router = router.merge(mcp_router);
    }

    if !tui {
    eprintln!("────────────────────────────────────────────────────────");
    eprintln!(" browser-use-mcp {}", env!("CARGO_PKG_VERSION"));
    eprintln!(" Chrome   : {}", if chrome::is_embedded() { "built-in (embedded)" } else { "auto-download / --chrome" });
    eprintln!(" Data dir : {}", data_dir.display());
    eprintln!(" Mirror   : {}", app.mirror_url());
    if cli.http.is_some() {
        eprintln!(" MCP      : {}/mcp   (Authorization: Bearer {})", app.base(), token.as_deref().unwrap_or(""));
        eprintln!("            {}/mcp?token={}", app.base(), token.as_deref().unwrap_or(""));
    } else {
        eprintln!(" MCP      : stdio{}", if tunneled { " + HTTP /mcp via tunnel" } else { "" });
    }
    eprintln!("────────────────────────────────────────────────────────");
    }

    if tunneled {
        tunnel::start(app.clone(), local.port(), cli.tunnel_token.clone(), !tui).await?;
    }

    let server = axum::serve(listener, router.into_make_service());
    if cli.http.is_some() {
        let mode = if local_http { "local HTTP".to_string() } else { "remote HTTP".to_string() };
        if tui {
            let srv = tokio::spawn(async move { server.await });
            tokio::select! {
                r = tui::run(app.clone(), mode) => r?,
                _ = shutdown_signal() => {},
            }
            srv.abort();
        } else {
            server.with_graceful_shutdown(shutdown_signal()).await?;
        }
    } else {
        tokio::spawn(async move {
            if let Err(e) = server.await {
                tracing::error!("mirror server: {e}");
            }
        });
        let svc = mcp::BrowserMcp::new(app.clone()).serve(stdio()).await?;
        tokio::select! {
            _ = svc.waiting() => {},
            _ = shutdown_signal() => {},
        }
    }
    mgr.shutdown().await;
    Ok(())
}
