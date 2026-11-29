//! MCP tools exposed to the agent.
use crate::{App, input, js};
use anyhow::{Result, anyhow};
use base64::Engine;
use chromiumoxide::{
    cdp::browser_protocol::{
        input::{DispatchMouseEventType, MouseButton},
        page::{CaptureScreenshotFormat, NavigateParams},
    },
    page::ScreenshotParams,
};
use rmcp::{
    ErrorData, ServerHandler,
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::{CallToolResult, ContentBlock, ServerCapabilities, ServerConfig},
    schemars, tool, tool_handler, tool_router,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{future::Future, sync::Arc, time::Duration, time::Instant};

#[derive(Clone)]
pub struct BrowserMcp {
    app: Arc<App>,
    #[allow(dead_code)]
    tool_router: ToolRouter<Self>,
}

struct Out {
    blocks: Vec<ContentBlock>,
    summary: String,
    point: Option<(f64, f64)>,
}

impl Out {
    fn text(s: impl Into<String>) -> Self {
        let s = s.into();
        Self { summary: short(&s), blocks: vec![ContentBlock::text(s)], point: None }
    }
    fn at(mut self, x: f64, y: f64) -> Self {
        self.point = Some((x, y));
        self
    }
}

fn short(s: &str) -> String {
    let one = s.lines().next().unwrap_or("");
    if one.chars().count() > 140 { format!("{}…", one.chars().take(140).collect::<String>()) } else { one.to_string() }
}

// ------------------------------------------------------------------ params

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct SessionCreateP {
    #[schemars(description = "Persistent profile name (cookies/logins kept across restarts). Default: `default`.")]
    pub profile: Option<String>,
    #[schemars(description = "Ephemeral incognito context; everything is wiped on session_close.")]
    pub incognito: Option<bool>,
    pub label: Option<String>,
    #[schemars(description = "Optional first URL.")]
    pub url: Option<String>,
}
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct SessionIdP {
    pub session_id: String,
}
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct NameP {
    pub name: String,
}
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct TabNewP {
    pub url: Option<String>,
    #[schemars(description = "Open in a new browser window instead of a tab.")]
    pub new_window: Option<bool>,
    #[schemars(description = "Session to open in (default: current session).")]
    pub session_id: Option<String>,
}
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct TabIdP {
    pub tab_id: String,
}
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct UrlP {
    pub url: String,
}
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct TargetP {
    #[serde(rename = "ref")]
    #[schemars(rename = "ref", description = "Element ref number from `snapshot`, e.g. 12.")]
    pub r#ref: Option<u32>,
    #[schemars(description = "CSS selector (alternative to ref).")]
    pub selector: Option<String>,
    #[schemars(description = "Viewport X in CSS px (alternative to ref/selector).")]
    pub x: Option<f64>,
    pub y: Option<f64>,
}
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ClickP {
    #[serde(flatten)]
    pub target: TargetP,
    #[schemars(description = "left | right | middle")]
    pub button: Option<String>,
    pub double: Option<bool>,
}
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct TypeP {
    pub text: String,
    #[serde(rename = "ref")]
    #[schemars(rename = "ref", description = "Field ref from `snapshot`. Omit to type into the focused element.")]
    pub r#ref: Option<u32>,
    pub selector: Option<String>,
    #[schemars(description = "Replace existing content first.")]
    pub clear: Option<bool>,
    #[schemars(description = "Press Enter after typing.")]
    pub submit: Option<bool>,
}
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct PressP {
    #[schemars(description = "Key or combo: Enter, Tab, Escape, ArrowDown, Control+A, Meta+L …")]
    pub key: String,
    #[schemars(description = "press (default) | down | up — down/up to hold keys like Shift.")]
    pub action: Option<String>,
    pub repeat: Option<u32>,
}
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ScrollP {
    #[schemars(description = "Vertical pixels (positive = down). Default 600.")]
    pub dy: Option<f64>,
    pub dx: Option<f64>,
    pub x: Option<f64>,
    pub y: Option<f64>,
}
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct SelectP {
    #[serde(rename = "ref")]
    #[schemars(rename = "ref")]
    pub r#ref: Option<u32>,
    pub selector: Option<String>,
    #[schemars(description = "Option value or visible text.")]
    pub value: String,
}
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct EvalP {
    #[schemars(description = "JavaScript expression evaluated in the page; result returned as JSON.")]
    pub expression: String,
}
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct WaitP {
    #[schemars(description = "Wait until the URL contains this.")]
    pub url: Option<String>,
    #[schemars(description = "Wait until no network activity for 500 ms.")]
    pub network_idle: Option<bool>,
    #[schemars(description = "Just sleep this long.")]
    pub time_ms: Option<u64>,
    pub selector: Option<String>,
    #[schemars(description = "Wait until this text appears on the page.")]
    pub text: Option<String>,
    #[schemars(description = "Default 10000.")]
    pub timeout_ms: Option<u64>,
}
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ShotP {
    pub full_page: Option<bool>,
    #[serde(rename = "ref")]
    #[schemars(rename = "ref", description = "Screenshot just this element.")]
    pub r#ref: Option<u32>,
    pub selector: Option<String>,
}
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ReadP {
    #[schemars(description = "Max characters (default 20000).")]
    pub max_chars: Option<usize>,
}


#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct DragP {
    pub from_ref: Option<u32>,
    pub from_selector: Option<String>,
    pub from_x: Option<f64>,
    pub from_y: Option<f64>,
    pub to_ref: Option<u32>,
    pub to_selector: Option<String>,
    pub to_x: Option<f64>,
    pub to_y: Option<f64>,
}
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct FieldP {
    #[serde(rename = "ref")]
    #[schemars(rename = "ref")]
    pub r#ref: Option<u32>,
    pub selector: Option<String>,
    #[schemars(description = "Text for inputs; option value/text for selects; \"true\"/\"false\" for checkboxes/radios.")]
    pub value: String,
}
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct FillFormP {
    pub fields: Vec<FieldP>,
    pub submit: Option<bool>,
}
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct UploadP {
    #[serde(rename = "ref")]
    #[schemars(rename = "ref")]
    pub r#ref: Option<u32>,
    pub selector: Option<String>,
    #[schemars(description = "File paths on the machine running this server.")]
    pub files: Option<Vec<String>>,
    #[schemars(description = "URLs to download and upload (handy in remote mode).")]
    pub urls: Option<Vec<String>>,
}
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct DialogP {
    pub accept: bool,
    pub prompt_text: Option<String>,
}
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ConsoleP {
    pub limit: Option<usize>,
    #[schemars(description = "Filter by level: log, info, warning, error, exception, debug.")]
    pub level: Option<String>,
    pub clear: Option<bool>,
}
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct NetP {
    #[schemars(description = "Substring filter on URL.")]
    pub filter: Option<String>,
    pub limit: Option<usize>,
    pub failed_only: Option<bool>,
    pub clear: Option<bool>,
}
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct NetDetailP {
    pub request_id: String,
    #[schemars(description = "Include response body (default true, truncated to 50k chars).")]
    pub body: Option<bool>,
}
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct CookiesGetP {
    pub urls: Option<Vec<String>>,
}
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct CookiesSetP {
    #[schemars(description = "CDP CookieParam objects: {name, value, url | domain, path, secure, httpOnly, sameSite, expires}.")]
    pub cookies: Vec<Value>,
}
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct StorageP {
    #[schemars(description = "get | set | remove | clear")]
    pub action: String,
    pub key: Option<String>,
    pub value: Option<String>,
    #[schemars(description = "Use sessionStorage instead of localStorage.")]
    pub session: Option<bool>,
}
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct HtmlP {
    pub selector: Option<String>,
    pub max_chars: Option<usize>,
}
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct PdfP {
    pub landscape: Option<bool>,
    pub print_background: Option<bool>,
}
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct EmulateP {
    #[schemars(description = "Preset: iphone, iphone-se, pixel, galaxy, ipad, desktop, desktop-hd.")]
    pub device: Option<String>,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub dpr: Option<f64>,
    pub mobile: Option<bool>,
    pub user_agent: Option<String>,
    pub latitude: Option<f64>,
    pub longitude: Option<f64>,
    #[schemars(description = "IANA zone, e.g. Asia/Jakarta.")]
    pub timezone: Option<String>,
    #[schemars(description = "e.g. id-ID")]
    pub locale: Option<String>,
    #[schemars(description = "dark | light")]
    pub color_scheme: Option<String>,
    #[schemars(description = "none | offline | slow3g | fast3g")]
    pub network: Option<String>,
    #[schemars(description = "CPU slowdown factor, 1 = off.")]
    pub cpu_throttle: Option<f64>,
    #[schemars(description = "Clear all emulation.")]
    pub reset: Option<bool>,
}
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct HeadersP {
    pub headers: std::collections::BTreeMap<String, String>,
}
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct BlockP {
    #[schemars(description = "URL patterns with * wildcards, e.g. *://*.doubleclick.net/*. Empty list = unblock all.")]
    pub patterns: Vec<String>,
}
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct CdpP {
    #[schemars(description = "Any Chrome DevTools Protocol method, e.g. DOM.getDocument, Performance.getMetrics, Storage.getUsageAndQuota.")]
    pub method: String,
    pub params: Option<Value>,
    #[schemars(description = "page (current tab, default) or browser.")]
    pub target: Option<String>,
}
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct DomQueryP {
    pub selector: String,
    pub limit: Option<usize>,
}
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct StyleP {
    #[serde(rename = "ref")]
    #[schemars(rename = "ref")]
    pub r#ref: Option<u32>,
    pub selector: Option<String>,
    #[schemars(description = "CSS properties to return (default: a useful subset).")]
    pub props: Option<Vec<String>>,
}
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct TraceP {
    #[schemars(description = "Trace categories (default: devtools timeline set).")]
    pub categories: Option<String>,
}
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ExtInstallP {
    #[schemars(description = "Chrome Web Store id or URL, .crx/.zip URL or path, or unpacked extension folder.")]
    pub source: String,
    #[schemars(description = "Profile (default: current session's profile).")]
    pub profile: Option<String>,
}
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ExtIdP {
    pub id: String,
    pub profile: Option<String>,
}
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ExtProfileP {
    pub profile: Option<String>,
}
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ExtEnableP {
    pub id: String,
    pub enabled: bool,
    pub profile: Option<String>,
}
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ExtOpenP {
    pub id: String,
    #[schemars(description = "popup | options | relative path inside the extension.")]
    pub page: Option<String>,
    pub profile: Option<String>,
}
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ExtStorageP {
    pub id: String,
    #[schemars(description = "local | sync | session")]
    pub area: Option<String>,
    #[schemars(description = "get | set | clear")]
    pub action: String,
    #[schemars(description = "Object of values for set.")]
    pub values: Option<Value>,
    pub profile: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct UpdateP {
    #[schemars(description = "Only check for a newer version (default false).")]
    pub check_only: Option<bool>,
    #[schemars(description = "Reinstall even if up to date.")]
    pub force: Option<bool>,
}
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct TunnelStartP {
    #[schemars(description = "Cloudflare named-tunnel token (Zero Trust → Tunnels). Omit for a quick https://*.trycloudflare.com tunnel.")]
    pub named_token: Option<String>,
    #[schemars(description = "Seconds to wait for the public URL (default 30).")]
    pub wait_s: Option<u64>,
}
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct SettingsP {
    #[schemars(description = "Show a real Chrome window (CLI --headed).")]
    pub headed: Option<bool>,
    #[schemars(description = "Disable the Chrome sandbox (CLI --no-sandbox).")]
    pub no_sandbox: Option<bool>,
    #[schemars(description = "Viewport WIDTHxHEIGHT, e.g. 1440x900 (CLI --window).")]
    pub window: Option<String>,
    #[schemars(description = "Seconds of human inactivity before the agent resumes (CLI --idle-release).")]
    pub idle_release: Option<f64>,
    #[schemars(description = "Mirror JPEG quality 1-100 (CLI --jpeg-quality).")]
    pub jpeg_quality: Option<i64>,
    #[schemars(description = "Chrome executable to use instead of the built-in one; empty string = back to built-in (CLI --chrome).")]
    pub chrome_path: Option<String>,
    #[schemars(description = "Reopen persistent sessions on next start (CLI --no-restore = false).")]
    pub restore: Option<bool>,
    #[schemars(description = "Native mode: installed Google Chrome, headful (private Xvfb if there is no display), non-root, minimal flags, nothing injected (CLI --native).")]
    pub native: Option<bool>,
    #[schemars(description = "Built-in Chrome only: mask the headless user agent and navigator.webdriver (CLI --stealth). Off by default.")]
    pub stealth: Option<bool>,
    #[schemars(description = "Connect mode: CDP endpoint of an already-running browser, e.g. ws://127.0.0.1:9223/devtools/browser or http://127.0.0.1:9222. Empty string = launch our own again (CLI --connect).")]
    pub connect: Option<String>,
    #[schemars(description = "Save to settings.json so they survive restarts (default true).")]
    pub persist: Option<bool>,
    #[schemars(description = "Restart running Chrome processes so browser settings apply now (default true). Tabs are reopened.")]
    pub restart_browsers: Option<bool>,
}
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct TokenP {
    #[schemars(description = "New access token. Omit to generate a random one.")]
    pub token: Option<String>,
    #[schemars(description = "Remove the token (only allowed when the server is not exposed).")]
    pub clear: Option<bool>,
}
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct PublicUrlP {
    #[schemars(description = "Public base URL for links, e.g. https://browser.example.com. Empty = clear (CLI --public-url).")]
    pub url: String,
}
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ListenP {
    #[schemars(description = "Extra address to serve MCP (/mcp) + mirror on, e.g. 0.0.0.0:7878 (CLI --http).")]
    pub addr: String,
}
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct AgentP {
    #[schemars(description = "claude-code, claude-desktop, claude-web, chatgpt, codex, cursor, windsurf, vscode, cline, gemini, zed, or all")]
    pub agent: String,
    #[schemars(description = "Remote MCP URL (https://HOST/mcp). Defaults to this server's public URL when a tunnel/public URL is active and the agent is remote-only.")]
    pub url: Option<String>,
    pub token: Option<String>,
    #[schemars(description = "Server name in the agent (default browser).")]
    pub name: Option<String>,
    #[schemars(description = "Extra flags for locally launched servers, e.g. [\"--headed\"].")]
    pub server_args: Option<Vec<String>>,
}

// ------------------------------------------------------------------ core

impl BrowserMcp {
    pub fn new(app: Arc<App>) -> Self {
        Self { app, tool_router: Self::tool_router() }
    }

    /// Runs a page action through the takeover gate, logs it, streams it to the mirror.
    async fn act<F, Fut>(&self, tool: &str, args: Value, f: F) -> Result<CallToolResult, ErrorData>
    where
        F: FnOnce(Arc<App>, Arc<crate::manager::Session>, Arc<crate::manager::Tab>) -> Fut,
        Fut: Future<Output = Result<Out>>,
    {
        let m = &self.app.mgr;
        let s = match m.ensure_session().await {
            Ok(s) => s,
            Err(e) => return Ok(CallToolResult::error(vec![ContentBlock::text(format!("browser unavailable: {e:#}"))])),
        };
        let waited = match s.control.wait_agent(Duration::from_secs(120)).await {
            Ok(w) => w,
            Err(()) => {
                return Ok(CallToolResult::error(vec![ContentBlock::text(
                    "A human is controlling the browser right now (seamless takeover). Wait a bit and retry.",
                )]));
            }
        };
        let tab = match m.ensure_tab(&s).await {
            Ok(t) => t,
            Err(e) => return Ok(CallToolResult::error(vec![ContentBlock::text(format!("{e:#}"))])),
        };
        let start_id = uuid::Uuid::new_v4().to_string();
        m.bus.emit(json!({ "t": "action", "phase": "start", "key": start_id, "session": s.id, "tab": tab.id,
                           "actor": "agent", "tool": tool, "args": args }));
        let t0 = Instant::now();
        let res = if tool != "handle_dialog" && let Some(d) = tab.log.dialog() {
            Err(anyhow!("a JavaScript {} dialog is open: {:?} — call handle_dialog first", d["type"].as_str().unwrap_or(""), d["message"].as_str().unwrap_or("")))
        } else {
            let dialog = tab.log.dialog_notify.notified();
            tokio::pin!(dialog);
            dialog.as_mut().enable();
            tokio::select! {
                r = f(self.app.clone(), s.clone(), tab.clone()) => r,
                _ = dialog, if tool != "handle_dialog" => {
                    let d = tab.log.dialog().unwrap_or_default();
                    Ok(Out::text(format!("A JavaScript {} dialog opened: {:?}. Call handle_dialog (accept true/false).",
                        d["type"].as_str().unwrap_or(""), d["message"].as_str().unwrap_or(""))))
                }
            }
        };
        let ms = t0.elapsed().as_millis() as i64;
        let note = s.control.take_note();
        let _ = waited;
        let (ok, mut blocks, summary, point) = match res {
            Ok(o) => (true, o.blocks, o.summary, o.point),
            Err(e) => {
                let msg = format!("{e:#}");
                (false, vec![ContentBlock::text(format!("error: {msg}"))], short(&msg), None)
            }
        };
        m.log(&s.id, Some(&tab.id), "agent", tool, args, &summary, ok, ms, point);
        if let Some(n) = note {
            blocks.insert(0, ContentBlock::text(n));
        }
        m.push_state().await;
        Ok(if ok { CallToolResult::success(blocks) } else { CallToolResult::error(blocks) })
    }

    /// Non-page management call (sessions, tabs), still logged to the timeline.
    async fn manage<Fut>(&self, tool: &str, args: Value, fut: Fut) -> Result<CallToolResult, ErrorData>
    where
        Fut: Future<Output = Result<String>>,
    {
        let t0 = Instant::now();
        let res = fut.await;
        let ms = t0.elapsed().as_millis() as i64;
        let sid = self.app.mgr.current_session_id().unwrap_or_default();
        match res {
            Ok(text) => {
                self.app.mgr.log(&sid, None, "agent", tool, args, &short(&text), true, ms, None);
                Ok(CallToolResult::success(vec![ContentBlock::text(text)]))
            }
            Err(e) => {
                let msg = format!("{e:#}");
                self.app.mgr.log(&sid, None, "agent", tool, args, &short(&msg), false, ms, None);
                Ok(CallToolResult::error(vec![ContentBlock::text(format!("error: {msg}"))]))
            }
        }
    }
}

async fn resolve_point(tab: &crate::manager::Tab, t: &TargetP) -> Result<(f64, f64)> {
    if let (Some(x), Some(y)) = (t.x, t.y) {
        return Ok((x, y));
    }
    if t.r#ref.is_none() && t.selector.is_none() {
        return Err(anyhow!("give `ref` (from snapshot), `selector`, or `x`+`y`"));
    }
    let v: Option<Value> = tab.page.evaluate(js::locate(t.r#ref, t.selector.as_deref())).await?.into_value().ok();
    let v = v.filter(|v| !v.is_null()).ok_or_else(|| {
        anyhow!("element not found (ref {:?} / selector {:?}); take a new snapshot", t.r#ref, t.selector)
    })?;
    // let layout settle after scrollIntoView
    tokio::time::sleep(Duration::from_millis(60)).await;
    Ok((v["x"].as_f64().unwrap_or(0.0), v["y"].as_f64().unwrap_or(0.0)))
}

async fn settle(tab: &crate::manager::Tab) {
    // short, bounded wait so the agent sees the effect of its action
    let _ = tokio::time::timeout(Duration::from_millis(800), tab.page.wait_for_navigation()).await;
}

async fn page_line(tab: &crate::manager::Tab) -> String {
    let url = tab.page.url().await.ok().flatten().unwrap_or_default();
    let title = tab.page.get_title().await.ok().flatten().unwrap_or_default();
    format!("tab {} — {title} — {url}", tab.id)
}

// ------------------------------------------------------------------ tools

#[tool_router]
impl BrowserMcp {
    // ---------- sessions & profiles
    #[tool(description = "Create a browser session bound to a persistent profile (logins kept) or an incognito context. Becomes the current session.")]
    async fn session_create(&self, Parameters(p): Parameters<SessionCreateP>) -> Result<CallToolResult, ErrorData> {
        let args = json!({ "profile": p.profile, "incognito": p.incognito, "label": p.label, "url": p.url });
        let app = self.app.clone();
        self.manage("session_create", args, async move {
            let s = app
                .mgr
                .create_session(p.profile, p.incognito.unwrap_or(false), p.label, None, p.url.into_iter().collect())
                .await?;
            Ok(format!(
                "session {} created (profile {}, incognito {}). Mirror: {}",
                s.id,
                s.profile,
                s.incognito,
                app.mirror_url()
            ))
        })
        .await
    }

    #[tool(description = "List sessions with their tabs, windows and who is in control.")]
    async fn session_list(&self) -> Result<CallToolResult, ErrorData> {
        let st = self.app.mgr.state().await;
        Ok(CallToolResult::success(vec![ContentBlock::text(serde_json::to_string_pretty(&st).unwrap())]))
    }

    #[tool(description = "Make a session current for the following tool calls.")]
    async fn session_select(&self, Parameters(p): Parameters<SessionIdP>) -> Result<CallToolResult, ErrorData> {
        let app = self.app.clone();
        self.manage("session_select", json!({ "session_id": p.session_id }), async move {
            let s = app.mgr.select_session(&p.session_id)?;
            app.mgr.push_state().await;
            Ok(format!("current session: {}", s.id))
        })
        .await
    }

    #[tool(description = "Close a session and its tabs. Incognito data is discarded; persistent profile data stays.")]
    async fn session_close(&self, Parameters(p): Parameters<SessionIdP>) -> Result<CallToolResult, ErrorData> {
        let app = self.app.clone();
        self.manage("session_close", json!({ "session_id": p.session_id }), async move {
            app.mgr.close_session(&p.session_id).await?;
            Ok(format!("closed {}", p.session_id))
        })
        .await
    }

    #[tool(description = "List persistent Chrome profiles.")]
    async fn profile_list(&self) -> Result<CallToolResult, ErrorData> {
        let v = self.app.db.profiles().unwrap_or_default();
        Ok(CallToolResult::success(vec![ContentBlock::text(json!(v).to_string())]))
    }

    #[tool(description = "Delete a persistent profile and all its data (cookies, logins). Must have no open sessions.")]
    async fn profile_delete(&self, Parameters(p): Parameters<NameP>) -> Result<CallToolResult, ErrorData> {
        let app = self.app.clone();
        self.manage("profile_delete", json!({ "name": p.name }), async move {
            app.mgr.delete_profile(&p.name).await?;
            Ok(format!("deleted profile {}", p.name))
        })
        .await
    }

    // ---------- tabs & windows
    #[tool(description = "Open a new tab (or window) in the current or given session; it becomes current.")]
    async fn tab_new(&self, Parameters(p): Parameters<TabNewP>) -> Result<CallToolResult, ErrorData> {
        let app = self.app.clone();
        let args = json!({ "url": p.url, "new_window": p.new_window, "session_id": p.session_id });
        self.manage("tab_new", args, async move {
            let s = match p.session_id {
                Some(id) => app.mgr.select_session(&id)?,
                None => app.mgr.ensure_session().await?,
            };
            let t = app.mgr.new_tab(&s, p.url.as_deref().unwrap_or("about:blank"), p.new_window.unwrap_or(false)).await?;
            Ok(format!("opened {} (window {:?})", t.id, t.window_id))
        })
        .await
    }

    #[tool(description = "List tabs of the current session.")]
    async fn tab_list(&self) -> Result<CallToolResult, ErrorData> {
        let st = self.app.mgr.state().await;
        let cur = st["current_session"].clone();
        let s = st["sessions"].as_array().and_then(|a| a.iter().find(|s| s["id"] == cur).cloned()).unwrap_or(Value::Null);
        Ok(CallToolResult::success(vec![ContentBlock::text(serde_json::to_string_pretty(&s).unwrap())]))
    }

    #[tool(description = "Switch to a tab (any session).")]
    async fn tab_select(&self, Parameters(p): Parameters<TabIdP>) -> Result<CallToolResult, ErrorData> {
        let app = self.app.clone();
        self.manage("tab_select", json!({ "tab_id": p.tab_id }), async move {
            let t = app.mgr.select_tab(&p.tab_id).await?;
            Ok(format!("current {}", page_line(&t).await))
        })
        .await
    }

    #[tool(description = "Close a tab.")]
    async fn tab_close(&self, Parameters(p): Parameters<TabIdP>) -> Result<CallToolResult, ErrorData> {
        let app = self.app.clone();
        self.manage("tab_close", json!({ "tab_id": p.tab_id }), async move {
            app.mgr.close_tab(&p.tab_id).await?;
            Ok(format!("closed {}", p.tab_id))
        })
        .await
    }

    // ---------- navigation
    #[tool(description = "Navigate the current tab to a URL and wait for load.")]
    async fn navigate(&self, Parameters(p): Parameters<UrlP>) -> Result<CallToolResult, ErrorData> {
        let url = if p.url.contains("://") || p.url.starts_with("about:") { p.url.clone() } else { format!("https://{}", p.url) };
        self.act("navigate", json!({ "url": url }), |_, _, tab| async move {
            tab.page.goto(NavigateParams::new(url)).await?;
            Ok(Out::text(page_line(&tab).await))
        })
        .await
    }

    #[tool(description = "Go back in history.")]
    async fn back(&self) -> Result<CallToolResult, ErrorData> {
        self.act("back", json!({}), |_, _, tab| async move {
            tab.page.evaluate("history.back()").await?;
            settle(&tab).await;
            Ok(Out::text(page_line(&tab).await))
        })
        .await
    }

    #[tool(description = "Go forward in history.")]
    async fn forward(&self) -> Result<CallToolResult, ErrorData> {
        self.act("forward", json!({}), |_, _, tab| async move {
            tab.page.evaluate("history.forward()").await?;
            settle(&tab).await;
            Ok(Out::text(page_line(&tab).await))
        })
        .await
    }

    #[tool(description = "Reload the current tab.")]
    async fn reload(&self) -> Result<CallToolResult, ErrorData> {
        self.act("reload", json!({}), |_, _, tab| async move {
            tab.page.reload().await?;
            Ok(Out::text(page_line(&tab).await))
        })
        .await
    }

    // ---------- reading
    #[tool(description = "Numbered list of interactive elements ([ref] role \"label\" …) plus visible page text. Use the refs with click/type/hover/select_option.")]
    async fn snapshot(&self) -> Result<CallToolResult, ErrorData> {
        self.act("snapshot", json!({}), |_, _, tab| async move {
            let v: Value = tab.page.evaluate(js::SNAPSHOT).await?.into_value()?;
            let text = format!(
                "{}\nURL: {}\nTitle: {}\nScroll: {}\n\n## Interactive elements\n{}\n\n## Page text\n{}",
                tab.id,
                v["url"].as_str().unwrap_or(""),
                v["title"].as_str().unwrap_or(""),
                v["scroll"],
                v["elements"].as_str().unwrap_or(""),
                v["text"].as_str().unwrap_or("")
            );
            let mut o = Out::text(text);
            o.summary = format!("{} elements", v["elements"].as_str().unwrap_or("").lines().count());
            Ok(o)
        })
        .await
    }

    #[tool(description = "Full visible text of the page.")]
    async fn read_text(&self, Parameters(p): Parameters<ReadP>) -> Result<CallToolResult, ErrorData> {
        let max = p.max_chars.unwrap_or(20000);
        self.act("read_text", json!({ "max_chars": max }), |_, _, tab| async move {
            let t: String = tab.page.evaluate("document.body ? document.body.innerText : ''").await?.into_value()?;
            let t: String = t.chars().take(max).collect();
            let mut o = Out::text(t);
            o.summary = format!("{} chars", o.summary.len());
            Ok(o)
        })
        .await
    }

    #[tool(description = "Screenshot of the current tab (JPEG).")]
    async fn screenshot(&self, Parameters(p): Parameters<ShotP>) -> Result<CallToolResult, ErrorData> {
        let full = p.full_page.unwrap_or(false);
        self.act("screenshot", json!({ "full_page": full, "ref": p.r#ref, "selector": p.selector }), |_, _, tab| async move {
            let mut b = ScreenshotParams::builder().format(CaptureScreenshotFormat::Jpeg).quality(75).full_page(full);
            if p.r#ref.is_some() || p.selector.is_some() {
                let q = TargetP { r#ref: p.r#ref, selector: p.selector.clone(), x: None, y: None };
                resolve_point(&tab, &q).await?;
                let sel = match (p.r#ref, &p.selector) { (Some(n), _) => format!("[data-bum-ref=\"{n}\"]"), (_, Some(s)) => s.clone(), _ => unreachable!() };
                let r: Value = tab.page.evaluate(format!("(() => {{ const r = document.querySelector({}).getBoundingClientRect(); return [r.left + scrollX, r.top + scrollY, r.width, r.height]; }})()", serde_json::to_string(&sel)?)).await?.into_value()?;
                let v = |i: usize| r[i].as_f64().unwrap_or(0.0);
                b = b.clip(chromiumoxide::cdp::browser_protocol::page::Viewport { x: v(0), y: v(1), width: v(2).max(1.0), height: v(3).max(1.0), scale: 1.0 }).capture_beyond_viewport(true);
            }
            let bytes = tab.page.screenshot(b.build()).await?;
            let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
            Ok(Out {
                blocks: vec![ContentBlock::image(b64, "image/jpeg"), ContentBlock::text(page_line(&tab).await)],
                summary: format!("{} KB", bytes.len() / 1024),
                point: None,
            })
        })
        .await
    }

    #[tool(description = "Evaluate JavaScript in the page and return the JSON result.")]
    async fn evaluate(&self, Parameters(p): Parameters<EvalP>) -> Result<CallToolResult, ErrorData> {
        self.act("evaluate", json!({ "expression": p.expression }), |_, _, tab| async move {
            let r = tab.page.evaluate(p.expression.as_str()).await?;
            let v: Value = r.into_value().unwrap_or(Value::Null);
            Ok(Out::text(serde_json::to_string_pretty(&v)?))
        })
        .await
    }

    #[tool(description = "Wait for a selector or text to appear.")]
    async fn wait_for(&self, Parameters(p): Parameters<WaitP>) -> Result<CallToolResult, ErrorData> {
        let timeout = p.timeout_ms.unwrap_or(10_000);
        let args = json!({ "selector": p.selector, "text": p.text, "url": p.url, "network_idle": p.network_idle, "time_ms": p.time_ms, "timeout_ms": timeout });
        self.act("wait_for", args, |_, _, tab| async move {
            if let Some(ms) = p.time_ms {
                tokio::time::sleep(Duration::from_millis(ms.min(120_000))).await;
                return Ok(Out::text(format!("waited {ms} ms")));
            }
            if p.network_idle.unwrap_or(false) {
                let t0 = Instant::now();
                while !tab.log.network_idle(500) {
                    if t0.elapsed() > Duration::from_millis(timeout) { return Err(anyhow!("network not idle after {timeout} ms")); }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                return Ok(Out::text(format!("network idle after {} ms", t0.elapsed().as_millis())));
            }
            let cond = match (&p.selector, &p.text, &p.url) {
                (Some(s), _, _) => format!("!!document.querySelector({})", serde_json::to_string(s)?),
                (None, Some(t), _) => format!("(document.body?.innerText||'').includes({})", serde_json::to_string(t)?),
                (None, None, Some(u)) => format!("location.href.includes({})", serde_json::to_string(u)?),
                _ => return Err(anyhow!("give selector, text, url, network_idle or time_ms")),
            };
            let t0 = Instant::now();
            loop {
                let ok: bool = tab.page.evaluate(cond.as_str()).await.ok().and_then(|r| r.into_value().ok()).unwrap_or(false);
                if ok {
                    return Ok(Out::text(format!("found after {} ms", t0.elapsed().as_millis())));
                }
                if t0.elapsed() > Duration::from_millis(timeout) {
                    return Err(anyhow!("timeout after {timeout} ms"));
                }
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        })
        .await
    }

    // ---------- interaction (real mouse/keyboard events, visible in the mirror)
    #[tool(description = "Click an element by snapshot ref, CSS selector, or x/y. Uses real mouse events.")]
    async fn click(&self, Parameters(p): Parameters<ClickP>) -> Result<CallToolResult, ErrorData> {
        let args = json!({ "ref": p.target.r#ref, "selector": p.target.selector, "x": p.target.x, "y": p.target.y,
                           "button": p.button, "double": p.double });
        self.act("click", args, |_, _, tab| async move {
            let (x, y) = resolve_point(&tab, &p.target).await?;
            let count = if p.double.unwrap_or(false) { 2 } else { 1 };
            input::click(&tab.page, x, y, p.button.as_deref().unwrap_or("left"), count).await?;
            settle(&tab).await;
            Ok(Out::text(format!("clicked at ({x:.0},{y:.0}) — {}", page_line(&tab).await)).at(x, y))
        })
        .await
    }

    #[tool(description = "Move the mouse over an element (hover menus, tooltips).")]
    async fn hover(&self, Parameters(p): Parameters<TargetP>) -> Result<CallToolResult, ErrorData> {
        let args = json!({ "ref": p.r#ref, "selector": p.selector, "x": p.x, "y": p.y });
        self.act("hover", args, |_, _, tab| async move {
            let (x, y) = resolve_point(&tab, &p).await?;
            input::mouse(&tab.page, DispatchMouseEventType::MouseMoved, x, y, MouseButton::None, 0, 0, (0., 0.), 0).await?;
            Ok(Out::text(format!("hovering ({x:.0},{y:.0})")).at(x, y))
        })
        .await
    }

    #[tool(name = "type", description = "Type text into a field (by ref/selector, or the focused element). Optional clear and submit (Enter).")]
    async fn type_text(&self, Parameters(p): Parameters<TypeP>) -> Result<CallToolResult, ErrorData> {
        let shown = if p.text.len() > 200 { format!("{}…", &p.text[..p.text.char_indices().nth(200).map(|x| x.0).unwrap_or(p.text.len())]) } else { p.text.clone() };
        let args = json!({ "text": shown, "ref": p.r#ref, "selector": p.selector, "clear": p.clear, "submit": p.submit });
        self.act("type", args, |_, _, tab| async move {
            let mut point = None;
            if p.r#ref.is_some() || p.selector.is_some() {
                let t = TargetP { r#ref: p.r#ref, selector: p.selector.clone(), x: None, y: None };
                let (x, y) = resolve_point(&tab, &t).await?;
                input::click(&tab.page, x, y, "left", 1).await?;
                point = Some((x, y));
            }
            if p.clear.unwrap_or(false) {
                tab.page.evaluate(js::focus_and_clear(p.r#ref, p.selector.as_deref(), true)).await?;
                input::press_combo(&tab.page, "Backspace").await?;
            }
            input::insert_text(&tab.page, &p.text).await?;
            if p.submit.unwrap_or(false) {
                input::press_combo(&tab.page, "Enter").await?;
                settle(&tab).await;
            }
            let mut o = Out::text(format!("typed {} chars{}", p.text.chars().count(), if p.submit == Some(true) { " + Enter" } else { "" }));
            o.point = point;
            Ok(o)
        })
        .await
    }

    #[tool(description = "Press a key or combo (Enter, Tab, Escape, ArrowDown, Control+A …).")]
    async fn press(&self, Parameters(p): Parameters<PressP>) -> Result<CallToolResult, ErrorData> {
        self.act("press", json!({ "key": p.key, "action": p.action, "repeat": p.repeat }), |_, _, tab| async move {
            match p.action.as_deref().unwrap_or("press") {
                "down" => input::key_event(&tab.page, true, &input::key_def(&p.key), 0).await?,
                "up" => input::key_event(&tab.page, false, &input::key_def(&p.key), 0).await?,
                _ => {
                    for _ in 0..p.repeat.unwrap_or(1).clamp(1, 200) {
                        input::press_combo(&tab.page, &p.key).await?;
                    }
                }
            }
            if p.key == "Enter" {
                settle(&tab).await;
            }
            Ok(Out::text(format!("{} {}", p.action.as_deref().unwrap_or("pressed"), p.key)))
        })
        .await
    }

    #[tool(description = "Scroll with the mouse wheel (dy positive = down).")]
    async fn scroll(&self, Parameters(p): Parameters<ScrollP>) -> Result<CallToolResult, ErrorData> {
        let args = json!({ "dx": p.dx, "dy": p.dy, "x": p.x, "y": p.y });
        self.act("scroll", args, |app, _, tab| async move {
            let (w, h) = app.cfg.window();
            let x = p.x.unwrap_or(w as f64 / 2.0);
            let y = p.y.unwrap_or(h as f64 / 2.0);
            let dy = p.dy.unwrap_or(600.0);
            input::mouse(&tab.page, DispatchMouseEventType::MouseWheel, x, y, MouseButton::None, 0, 0, (p.dx.unwrap_or(0.0), dy), 0)
                .await?;
            tokio::time::sleep(Duration::from_millis(150)).await;
            let pos: Value = tab.page.evaluate("[scrollX, scrollY, document.documentElement.scrollHeight]").await?.into_value()?;
            Ok(Out::text(format!("scrolled; position {pos}")).at(x, y))
        })
        .await
    }

    #[tool(description = "Choose an option in a <select> by value or visible text.")]
    async fn select_option(&self, Parameters(p): Parameters<SelectP>) -> Result<CallToolResult, ErrorData> {
        let args = json!({ "ref": p.r#ref, "selector": p.selector, "value": p.value });
        self.act("select_option", args, |_, _, tab| async move {
            let r: String = tab.page.evaluate(js::select_option(p.r#ref, p.selector.as_deref(), &p.value)).await?.into_value()?;
            if r.starts_with("selected") { Ok(Out::text(r)) } else { Err(anyhow!(r)) }
        })
        .await
    }


    #[tool(description = "Drag from one element/point to another (HTML5 drag-and-drop and mouse drags like sliders).")]
    async fn drag(&self, Parameters(p): Parameters<DragP>) -> Result<CallToolResult, ErrorData> {
        let args = json!({ "from_ref": p.from_ref, "from_selector": p.from_selector, "to_ref": p.to_ref, "to_selector": p.to_selector,
                           "from_x": p.from_x, "from_y": p.from_y, "to_x": p.to_x, "to_y": p.to_y });
        self.act("drag", args, |_, _, tab| async move {
            let a = resolve_point(&tab, &TargetP { r#ref: p.from_ref, selector: p.from_selector.clone(), x: p.from_x, y: p.from_y }).await?;
            let b = {
                let t = TargetP { r#ref: p.to_ref, selector: p.to_selector.clone(), x: p.to_x, y: p.to_y };
                if t.x.is_some() { (t.x.unwrap(), t.y.unwrap_or(0.0)) } else {
                    // locate without scrolling the source away
                    let v: Value = tab.page.evaluate(js::locate(t.r#ref, t.selector.as_deref()).replace("el.scrollIntoView({block:'center', inline:'center', behavior:'instant'});", "")).await?.into_value()?;
                    if v.is_null() { return Err(anyhow!("drop target not found")); }
                    (v["x"].as_f64().unwrap_or(0.0), v["y"].as_f64().unwrap_or(0.0))
                }
            };
            input::drag(&tab.page, a, b).await?;
            Ok(Out::text(format!("dragged ({:.0},{:.0}) → ({:.0},{:.0})", a.0, a.1, b.0, b.1)).at(b.0, b.1))
        })
        .await
    }

    #[tool(description = "Fill several form fields at once (text inputs, textareas, selects, checkboxes, radios), optionally submit.")]
    async fn fill_form(&self, Parameters(p): Parameters<FillFormP>) -> Result<CallToolResult, ErrorData> {
        let args = json!({ "fields": p.fields.iter().map(|f| json!({ "ref": f.r#ref, "selector": f.selector })).collect::<Vec<_>>(), "submit": p.submit });
        self.act("fill_form", args, |_, _, tab| async move {
            let mut done = vec![];
            let mut last = None;
            for f in &p.fields {
                let kind: String = tab.page.evaluate(format!("(() => {{ const el = {}; if (!el) return 'missing'; return el.tagName === 'SELECT' ? 'select' : (el.type === 'checkbox' || el.type === 'radio') ? 'check' : 'text'; }})()",
                    js::query(f.r#ref, f.selector.as_deref()))).await?.into_value()?;
                match kind.as_str() {
                    "missing" => return Err(anyhow!("field {:?}/{:?} not found", f.r#ref, f.selector)),
                    "select" => {
                        let r: String = tab.page.evaluate(js::select_option(f.r#ref, f.selector.as_deref(), &f.value)).await?.into_value()?;
                        if !r.starts_with("selected") { return Err(anyhow!(r)); }
                    }
                    "check" => {
                        let want = matches!(f.value.as_str(), "true" | "1" | "on" | "yes" | "checked");
                        let cur: bool = tab.page.evaluate(format!("{}.checked", js::query(f.r#ref, f.selector.as_deref()))).await?.into_value()?;
                        if cur != want {
                            let (x, y) = resolve_point(&tab, &TargetP { r#ref: f.r#ref, selector: f.selector.clone(), x: None, y: None }).await?;
                            input::click(&tab.page, x, y, "left", 1).await?;
                            last = Some((x, y));
                        }
                    }
                    _ => {
                        let (x, y) = resolve_point(&tab, &TargetP { r#ref: f.r#ref, selector: f.selector.clone(), x: None, y: None }).await?;
                        input::click(&tab.page, x, y, "left", 1).await?;
                        tab.page.evaluate(js::focus_and_clear(f.r#ref, f.selector.as_deref(), true)).await?;
                        input::press_combo(&tab.page, "Backspace").await?;
                        input::insert_text(&tab.page, &f.value).await?;
                        last = Some((x, y));
                    }
                }
                done.push(format!("{:?}", f.r#ref.map(|r| r.to_string()).or(f.selector.clone()).unwrap_or_default()));
            }
            if p.submit.unwrap_or(false) {
                input::press_combo(&tab.page, "Enter").await?;
                settle(&tab).await;
            }
            let mut o = Out::text(format!("filled {} field(s): {}", done.len(), done.join(", ")));
            o.point = last;
            Ok(o)
        })
        .await
    }

    #[tool(description = "Set files on an <input type=file> (local paths on the server, or URLs to fetch first).")]
    async fn upload_file(&self, Parameters(p): Parameters<UploadP>) -> Result<CallToolResult, ErrorData> {
        let args = json!({ "ref": p.r#ref, "selector": p.selector, "files": p.files, "urls": p.urls });
        self.act("upload_file", args, |app, _, tab| async move {
            let mut files: Vec<String> = p.files.clone().unwrap_or_default();
            if let Some(urls) = &p.urls {
                let dir = app.cfg.data_dir.join("uploads");
                std::fs::create_dir_all(&dir)?;
                for u in urls {
                    let bytes = reqwest::get(u).await?.error_for_status()?.bytes().await?;
                    let name = u.split(['?', '#']).next().unwrap_or("").rsplit('/').next().filter(|n| !n.is_empty()).unwrap_or("upload.bin");
                    let path = dir.join(format!("{}-{name}", &uuid::Uuid::new_v4().simple().to_string()[..6]));
                    std::fs::write(&path, &bytes)?;
                    files.push(path.to_string_lossy().to_string());
                }
            }
            if files.is_empty() { return Err(anyhow!("give files or urls")); }
            for f in &files { if !std::path::Path::new(f).exists() { return Err(anyhow!("file not found: {f}")); } }
            let sel = match (p.r#ref, &p.selector) { (Some(n), _) => format!("[data-bum-ref=\"{n}\"]"), (_, Some(s)) => s.clone(), _ => "input[type=file]".into() };
            let el = tab.page.find_element(sel).await?;
            let mut cmd = chromiumoxide::cdp::browser_protocol::dom::SetFileInputFilesParams::new(files.clone());
            cmd.backend_node_id = Some(el.backend_node_id);
            tab.page.execute(cmd).await?;
            Ok(Out::text(format!("set {} file(s): {}", files.len(), files.join(", "))))
        })
        .await
    }

    #[tool(description = "Accept or dismiss the open alert/confirm/prompt/beforeunload dialog.")]
    async fn handle_dialog(&self, Parameters(p): Parameters<DialogP>) -> Result<CallToolResult, ErrorData> {
        self.act("handle_dialog", json!({ "accept": p.accept, "prompt_text": p.prompt_text }), |_, _, tab| async move {
            let d = tab.log.dialog().ok_or_else(|| anyhow!("no dialog is open"))?;
            let mut cmd = chromiumoxide::cdp::browser_protocol::page::HandleJavaScriptDialogParams::new(p.accept);
            cmd.prompt_text = p.prompt_text.clone();
            tab.page.execute(cmd).await?;
            *tab.log.dialog.lock() = None;
            Ok(Out::text(format!("{} {} dialog {:?}", if p.accept { "accepted" } else { "dismissed" }, d["type"].as_str().unwrap_or(""), d["message"].as_str().unwrap_or(""))))
        })
        .await
    }

    #[tool(description = "Console messages and uncaught exceptions of the current tab.")]
    async fn console_messages(&self, Parameters(p): Parameters<ConsoleP>) -> Result<CallToolResult, ErrorData> {
        self.act("console_messages", json!({ "limit": p.limit, "level": p.level, "clear": p.clear }), |_, _, tab| async move {
            let mut q = tab.log.console.lock();
            let v: Vec<Value> = q.iter().filter(|m| p.level.as_ref().map(|l| m["level"] == l.as_str()).unwrap_or(true)).cloned().collect();
            let n = p.limit.unwrap_or(100);
            let v: Vec<Value> = v.into_iter().rev().take(n).rev().collect();
            if p.clear.unwrap_or(false) { q.clear(); }
            let mut o = Out::text(serde_json::to_string_pretty(&v)?);
            o.summary = format!("{} message(s)", v.len());
            Ok(o)
        })
        .await
    }

    #[tool(description = "Network requests of the current tab (method, url, status, type, size). Use network_request_detail for headers/body.")]
    async fn network_requests(&self, Parameters(p): Parameters<NetP>) -> Result<CallToolResult, ErrorData> {
        self.act("network_requests", json!({ "filter": p.filter, "limit": p.limit, "failed_only": p.failed_only }), |_, _, tab| async move {
            let mut q = tab.log.net.lock();
            let v: Vec<Value> = q.iter()
                .filter(|r| p.filter.as_ref().map(|f| r["url"].as_str().unwrap_or("").contains(f.as_str())).unwrap_or(true))
                .filter(|r| !p.failed_only.unwrap_or(false) || r.get("failed").is_some() || r["status"].as_i64().unwrap_or(0) >= 400)
                .map(|r| { let mut r = r.clone(); if let Some(o) = r.as_object_mut() { o.remove("req_headers"); o.remove("res_headers"); } r })
                .collect();
            let v: Vec<Value> = v.into_iter().rev().take(p.limit.unwrap_or(100)).rev().collect();
            if p.clear.unwrap_or(false) { q.clear(); }
            let mut o = Out::text(serde_json::to_string(&v)?);
            o.summary = format!("{} request(s)", v.len());
            Ok(o)
        })
        .await
    }

    #[tool(description = "Full detail of one request: request/response headers, status, timing and response body.")]
    async fn network_request_detail(&self, Parameters(p): Parameters<NetDetailP>) -> Result<CallToolResult, ErrorData> {
        self.act("network_request_detail", json!({ "request_id": p.request_id }), |_, _, tab| async move {
            let entry = tab.log.net.lock().iter().rev().find(|r| r["id"] == p.request_id.as_str()).cloned();
            let mut out = entry.unwrap_or_else(|| json!({ "id": p.request_id }));
            if p.body.unwrap_or(true) {
                let cmd = chromiumoxide::cdp::browser_protocol::network::GetResponseBodyParams::new(p.request_id.clone());
                match tab.page.execute(cmd).await {
                    Ok(r) => {
                        let body = if r.result.base64_encoded { format!("<base64 {} bytes>", r.result.body.len()) } else { r.result.body.chars().take(50_000).collect() };
                        out["body"] = json!(body);
                    }
                    Err(e) => out["body_error"] = json!(e.to_string()),
                }
            }
            Ok(Out::text(serde_json::to_string_pretty(&out)?))
        })
        .await
    }

    #[tool(description = "Get cookies (current page URL by default, or given URLs).")]
    async fn cookies_get(&self, Parameters(p): Parameters<CookiesGetP>) -> Result<CallToolResult, ErrorData> {
        self.act("cookies_get", json!({ "urls": p.urls }), |_, _, tab| async move {
            let mut cmd = chromiumoxide::cdp::browser_protocol::network::GetCookiesParams::default();
            cmd.urls = p.urls.clone();
            let r = tab.page.execute(cmd).await?;
            let mut o = Out::text(serde_json::to_string_pretty(&r.result.cookies)?);
            o.summary = format!("{} cookie(s)", r.result.cookies.len());
            Ok(o)
        })
        .await
    }

    #[tool(description = "Set cookies.")]
    async fn cookies_set(&self, Parameters(p): Parameters<CookiesSetP>) -> Result<CallToolResult, ErrorData> {
        let n = p.cookies.len();
        self.act("cookies_set", json!({ "count": n }), |_, _, tab| async move {
            let cookies: Vec<chromiumoxide::cdp::browser_protocol::network::CookieParam> = p.cookies.into_iter().map(serde_json::from_value).collect::<Result<_, _>>()?;
            tab.page.execute(chromiumoxide::cdp::browser_protocol::network::SetCookiesParams::new(cookies)).await?;
            Ok(Out::text(format!("set {n} cookie(s)")))
        })
        .await
    }

    #[tool(description = "Delete all cookies of the current session's browser context.")]
    async fn cookies_clear(&self) -> Result<CallToolResult, ErrorData> {
        self.act("cookies_clear", json!({}), |_, _, tab| async move {
            tab.page.execute(chromiumoxide::cdp::browser_protocol::network::ClearBrowserCookiesParams::default()).await?;
            Ok(Out::text("cookies cleared"))
        })
        .await
    }

    #[tool(description = "localStorage / sessionStorage of the current origin: get | set | remove | clear.")]
    async fn web_storage(&self, Parameters(p): Parameters<StorageP>) -> Result<CallToolResult, ErrorData> {
        self.act("web_storage", json!({ "action": p.action, "key": p.key, "session": p.session }), |_, _, tab| async move {
            let st = if p.session.unwrap_or(false) { "sessionStorage" } else { "localStorage" };
            let k = serde_json::to_string(&p.key.clone().unwrap_or_default())?;
            let v = serde_json::to_string(&p.value.clone().unwrap_or_default())?;
            let expr = match p.action.as_str() {
                "get" if p.key.is_some() => format!("{st}.getItem({k})"),
                "get" => format!("Object.fromEntries(Object.entries({st}))"),
                "set" => format!("({st}.setItem({k}, {v}), 'ok')"),
                "remove" => format!("({st}.removeItem({k}), 'ok')"),
                "clear" => format!("({st}.clear(), 'ok')"),
                a => return Err(anyhow!("unknown action {a}")),
            };
            let r: Value = tab.page.evaluate(expr).await?.into_value().unwrap_or(Value::Null);
            Ok(Out::text(serde_json::to_string_pretty(&r)?))
        })
        .await
    }

    #[tool(description = "HTML of the page or of an element (outerHTML).")]
    async fn get_html(&self, Parameters(p): Parameters<HtmlP>) -> Result<CallToolResult, ErrorData> {
        let max = p.max_chars.unwrap_or(50_000);
        self.act("get_html", json!({ "selector": p.selector, "max_chars": max }), |_, _, tab| async move {
            let expr = match &p.selector { Some(s) => format!("document.querySelector({})?.outerHTML ?? null", serde_json::to_string(s)?), None => "document.documentElement.outerHTML".into() };
            let h: Option<String> = tab.page.evaluate(expr).await?.into_value()?;
            let h = h.ok_or_else(|| anyhow!("element not found"))?;
            let mut o = Out::text(h.chars().take(max).collect::<String>());
            o.summary = format!("{} chars", h.len());
            Ok(o)
        })
        .await
    }

    #[tool(description = "Save the page as PDF; returns a download link and path.")]
    async fn pdf(&self, Parameters(p): Parameters<PdfP>) -> Result<CallToolResult, ErrorData> {
        self.act("pdf", json!({ "landscape": p.landscape }), |app, _, tab| async move {
            let mut cmd = chromiumoxide::cdp::browser_protocol::page::PrintToPdfParams::default();
            cmd.landscape = p.landscape;
            cmd.print_background = Some(p.print_background.unwrap_or(true));
            let bytes = tab.page.pdf(cmd).await?;
            let name = format!("page-{}.pdf", crate::db::now_ms());
            let path = app.mgr.downloads_dir().join(&name);
            std::fs::create_dir_all(app.mgr.downloads_dir())?;
            std::fs::write(&path, &bytes)?;
            Ok(Out::text(format!("saved {} KB → {}\ndownload: {}", bytes.len() / 1024, path.display(), app.file_url(&name))))
        })
        .await
    }

    #[tool(description = "Emulate device/viewport, user agent, geolocation, timezone, locale, dark mode, network (offline/slow3g/fast3g) and CPU throttling.")]
    async fn emulate(&self, Parameters(p): Parameters<EmulateP>) -> Result<CallToolResult, ErrorData> {
        let args = serde_json::to_value(json!({ "device": p.device, "width": p.width, "height": p.height, "dpr": p.dpr, "mobile": p.mobile,
            "user_agent": p.user_agent.as_ref().map(|_| "…"), "latitude": p.latitude, "longitude": p.longitude, "timezone": p.timezone,
            "locale": p.locale, "color_scheme": p.color_scheme, "network": p.network, "cpu_throttle": p.cpu_throttle, "reset": p.reset })).unwrap();
        self.act("emulate", args, |app, s, tab| async move {
            if (s.instance.native || s.instance.external || app.cfg.native())
                && (p.user_agent.is_some() || p.timezone.is_some() || p.locale.is_some() || p.device.is_some())
            {
                return Err(anyhow!(
                    "native/connect mode uses the browser as-is: user-agent, device, timezone and locale overrides are disabled. \
                     Viewport size, geolocation, dark mode, network and CPU throttling still work."
                ));
            }
            let done = crate::emulate::apply(&tab.page, &p).await?;
            Ok(Out::text(format!("emulation: {}", done.join(", "))))
        })
        .await
    }

    #[tool(description = "Send extra HTTP headers with every request from the current tab.")]
    async fn set_extra_headers(&self, Parameters(p): Parameters<HeadersP>) -> Result<CallToolResult, ErrorData> {
        self.act("set_extra_headers", json!({ "names": p.headers.keys().collect::<Vec<_>>() }), |_, _, tab| async move {
            let h = chromiumoxide::cdp::browser_protocol::network::Headers::new(serde_json::to_value(&p.headers)?);
            tab.page.execute(chromiumoxide::cdp::browser_protocol::network::SetExtraHttpHeadersParams::new(h)).await?;
            Ok(Out::text(format!("{} header(s) set", p.headers.len())))
        })
        .await
    }

    #[tool(description = "Block requests matching URL patterns (ads, trackers, heavy assets). Empty list unblocks.")]
    async fn block_urls(&self, Parameters(p): Parameters<BlockP>) -> Result<CallToolResult, ErrorData> {
        self.act("block_urls", json!({ "patterns": p.patterns }), |_, _, tab| async move {
            let pats: Vec<_> = p.patterns.iter().map(|x| chromiumoxide::cdp::browser_protocol::network::BlockPattern::new(x.clone(), true)).collect();
            let mut cmd = chromiumoxide::cdp::browser_protocol::network::SetBlockedUrLsParams::default();
            cmd.url_patterns = Some(pats);
            tab.page.execute(cmd).await?;
            Ok(Out::text(format!("blocking {} pattern(s)", p.patterns.len())))
        })
        .await
    }

    #[tool(description = "Downloads (state, file, path, link). Files land in the server's downloads folder.")]
    async fn list_downloads(&self) -> Result<CallToolResult, ErrorData> {
        let mut v = self.app.mgr.downloads();
        for d in &mut v {
            if let Some(path) = d["path"].as_str() && let Some(n) = std::path::Path::new(path).file_name() {
                d["link"] = json!(self.app.file_url(&n.to_string_lossy()));
            }
        }
        Ok(CallToolResult::success(vec![ContentBlock::text(serde_json::to_string_pretty(&v).unwrap())]))
    }

    // ---------- developer mode
    #[tool(description = "Developer mode: send ANY Chrome DevTools Protocol command to the current tab (default) or the browser, and get the raw result.")]
    async fn cdp(&self, Parameters(p): Parameters<CdpP>) -> Result<CallToolResult, ErrorData> {
        let args = json!({ "method": p.method, "params": p.params, "target": p.target });
        self.act("cdp", args, |_, s, tab| async move {
            let cmd = crate::emulate::Raw { method: p.method.clone(), params: p.params.clone().unwrap_or(json!({})) };
            let r = if p.target.as_deref() == Some("browser") { s.instance.browser.execute(cmd).await? } else { tab.page.execute(cmd).await? };
            let txt = serde_json::to_string_pretty(&r.result)?;
            let txt: String = if txt.len() > 200_000 { format!("{}… (truncated)", &txt[..txt.char_indices().nth(200_000).map(|c| c.0).unwrap_or(txt.len())]) } else { txt };
            Ok(Out::text(txt))
        })
        .await
    }

    #[tool(description = "Query DOM elements: tag, id, classes, attributes, text, box for each match.")]
    async fn dom_query(&self, Parameters(p): Parameters<DomQueryP>) -> Result<CallToolResult, ErrorData> {
        let limit = p.limit.unwrap_or(50);
        self.act("dom_query", json!({ "selector": p.selector, "limit": limit }), |_, _, tab| async move {
            let expr = format!(r#"[...document.querySelectorAll({})].slice(0,{limit}).map(el => {{ const r = el.getBoundingClientRect();
                return {{ tag: el.tagName.toLowerCase(), id: el.id || undefined, cls: el.className && typeof el.className === 'string' ? el.className : undefined,
                  attrs: Object.fromEntries([...el.attributes].filter(a => !['class','id','style'].includes(a.name)).slice(0,12).map(a => [a.name, a.value.slice(0,120)])),
                  text: (el.innerText||'').trim().slice(0,160), box: [Math.round(r.left), Math.round(r.top), Math.round(r.width), Math.round(r.height)] }}; }})"#, serde_json::to_string(&p.selector)?);
            let v: Value = tab.page.evaluate(expr).await?.into_value()?;
            let mut o = Out::text(serde_json::to_string_pretty(&v)?);
            o.summary = format!("{} match(es)", v.as_array().map(|a| a.len()).unwrap_or(0));
            Ok(o)
        })
        .await
    }

    #[tool(description = "Computed CSS styles of an element.")]
    async fn computed_style(&self, Parameters(p): Parameters<StyleP>) -> Result<CallToolResult, ErrorData> {
        self.act("computed_style", json!({ "ref": p.r#ref, "selector": p.selector }), |_, _, tab| async move {
            let props = p.props.clone().unwrap_or_else(|| ["display","position","width","height","margin","padding","color","background-color","font-family","font-size","font-weight","line-height","border","z-index","opacity","visibility","overflow","flex","grid-template-columns","transform"].iter().map(|s| s.to_string()).collect());
            let expr = format!("(() => {{ const el = {}; if (!el) return null; const cs = getComputedStyle(el); return Object.fromEntries({}.map(p => [p, cs.getPropertyValue(p)])); }})()",
                js::query(p.r#ref, p.selector.as_deref()), serde_json::to_string(&props)?);
            let v: Value = tab.page.evaluate(expr).await?.into_value().unwrap_or(Value::Null);
            if v.is_null() { return Err(anyhow!("element not found")); }
            Ok(Out::text(serde_json::to_string_pretty(&v)?))
        })
        .await
    }

    #[tool(description = "Performance metrics: CDP Performance.getMetrics + Web Vitals (LCP, CLS, FCP, TTFB) + navigation timing.")]
    async fn performance_metrics(&self) -> Result<CallToolResult, ErrorData> {
        self.act("performance_metrics", json!({}), |_, _, tab| async move {
            use chromiumoxide::cdp::browser_protocol::performance::{EnableParams, GetMetricsParams};
            let _ = tab.page.execute(EnableParams::default()).await;
            let m = tab.page.execute(GetMetricsParams::default()).await?;
            let metrics: serde_json::Map<String, Value> = m.result.metrics.iter().map(|x| (x.name.clone(), json!(x.value))).collect();
            let vitals: Value = tab.page.evaluate(js::VITALS).await?.into_value().unwrap_or(Value::Null);
            Ok(Out::text(serde_json::to_string_pretty(&json!({ "vitals": vitals, "metrics": metrics }))?))
        })
        .await
    }

    #[tool(description = "Start a performance trace (DevTools Performance panel format) on the current tab.")]
    async fn trace_start(&self, Parameters(p): Parameters<TraceP>) -> Result<CallToolResult, ErrorData> {
        self.act("trace_start", json!({ "categories": p.categories }), |app, _, tab| async move {
            app.traces.start(&tab, p.categories.clone()).await?;
            Ok(Out::text("tracing… call trace_stop to save"))
        })
        .await
    }

    #[tool(description = "Stop the trace; saves a .json loadable in DevTools → Performance, returns its link.")]
    async fn trace_stop(&self) -> Result<CallToolResult, ErrorData> {
        self.act("trace_stop", json!({}), |app, _, tab| async move {
            let (name, n) = app.traces.stop(&tab, &app.mgr.downloads_dir()).await?;
            Ok(Out::text(format!("{n} trace events → {}\ndownload: {}", app.mgr.downloads_dir().join(&name).display(), app.file_url(&name))))
        })
        .await
    }

    // ---------- extensions
    #[tool(description = "Install a Chrome extension into a profile: Chrome Web Store id/URL, .crx/.zip URL or path, or unpacked folder. Restarts that profile's Chrome (tabs reopen).")]
    async fn extension_install(&self, Parameters(p): Parameters<ExtInstallP>) -> Result<CallToolResult, ErrorData> {
        let app = self.app.clone();
        self.manage("extension_install", json!({ "source": p.source, "profile": p.profile }), async move {
            let profile = app.profile_or_current(p.profile).await;
            let v = crate::extensions::install(&app.mgr, &profile, &p.source).await?;
            Ok(serde_json::to_string_pretty(&v)?)
        })
        .await
    }

    #[tool(description = "List extensions of a profile (id, name, version, enabled, popup/options pages, permissions).")]
    async fn extension_list(&self, Parameters(p): Parameters<ExtProfileP>) -> Result<CallToolResult, ErrorData> {
        let profile = self.app.profile_or_current(p.profile).await;
        match crate::extensions::list(&self.app.mgr, &profile) {
            Ok(v) => Ok(CallToolResult::success(vec![ContentBlock::text(serde_json::to_string_pretty(&v).unwrap())])),
            Err(e) => Ok(CallToolResult::error(vec![ContentBlock::text(format!("{e:#}"))])),
        }
    }

    #[tool(description = "Remove (uninstall) an extension from a profile.")]
    async fn extension_remove(&self, Parameters(p): Parameters<ExtIdP>) -> Result<CallToolResult, ErrorData> {
        let app = self.app.clone();
        self.manage("extension_remove", json!({ "id": p.id, "profile": p.profile }), async move {
            let profile = app.profile_or_current(p.profile).await;
            crate::extensions::remove(&app.mgr, &profile, &p.id).await?;
            Ok(format!("removed {} from {profile}", p.id))
        })
        .await
    }

    #[tool(description = "Enable or disable an installed extension.")]
    async fn extension_set_enabled(&self, Parameters(p): Parameters<ExtEnableP>) -> Result<CallToolResult, ErrorData> {
        let app = self.app.clone();
        self.manage("extension_set_enabled", json!({ "id": p.id, "enabled": p.enabled, "profile": p.profile }), async move {
            let profile = app.profile_or_current(p.profile).await;
            crate::extensions::set_enabled(&app.mgr, &profile, &p.id, p.enabled).await?;
            Ok(format!("{} {}", if p.enabled { "enabled" } else { "disabled" }, p.id))
        })
        .await
    }

    #[tool(description = "Open an extension's popup, options page, or any of its pages in a new tab (so it can be driven with snapshot/click). Use page \"chrome://extensions\" via navigate for Chrome's own manager.")]
    async fn extension_open(&self, Parameters(p): Parameters<ExtOpenP>) -> Result<CallToolResult, ErrorData> {
        let app = self.app.clone();
        self.manage("extension_open", json!({ "id": p.id, "page": p.page }), async move {
            let profile = app.profile_or_current(p.profile).await;
            let url = crate::extensions::page_url(&app.mgr, &profile, &p.id, p.page.as_deref().unwrap_or("popup"))?;
            let s = app.mgr.ensure_session().await?;
            let t = app.mgr.new_tab(&s, &url, false).await?;
            Ok(format!("opened {url} in {}", t.id))
        })
        .await
    }

    #[tool(description = "Read/write an extension's chrome.storage (local | sync | session).")]
    async fn extension_storage(&self, Parameters(p): Parameters<ExtStorageP>) -> Result<CallToolResult, ErrorData> {
        let app = self.app.clone();
        self.manage("extension_storage", json!({ "id": p.id, "area": p.area, "action": p.action }), async move {
            let profile = app.profile_or_current(p.profile).await;
            let area = p.area.clone().unwrap_or_else(|| "local".into());
            if !["local", "sync", "session"].contains(&area.as_str()) { anyhow::bail!("area must be local, sync or session"); }
            let url = crate::extensions::page_url(&app.mgr, &profile, &p.id, "manifest.json")?;
            let s = app.mgr.ensure_session().await?;
            // a background tab in the extension's origin has chrome.storage
            let t = app.mgr.new_tab(&s, &url, false).await?;
            let expr = match p.action.as_str() {
                "get" => format!("chrome.storage.{area}.get(null)"),
                "set" => format!("chrome.storage.{area}.set({}).then(() => 'ok')", serde_json::to_string(&p.values.clone().unwrap_or(json!({})))?),
                "clear" => format!("chrome.storage.{area}.clear().then(() => 'ok')"),
                a => anyhow::bail!("unknown action {a}"),
            };
            let r = t.page.evaluate(expr).await;
            let _ = app.mgr.close_tab(&t.id).await;
            let v: Value = r?.into_value().unwrap_or(Value::Null);
            Ok(serde_json::to_string_pretty(&v)?)
        })
        .await
    }


    // ---------- server control (every CLI option, as a tool)
    #[tool(description = "Server status: version, mode, mirror/MCP/tunnel URLs, listeners, built-in Chrome, data dir and all settings.")]
    async fn server_info(&self) -> Result<CallToolResult, ErrorData> {
        let v = self.app.info().await;
        Ok(CallToolResult::success(vec![ContentBlock::text(serde_json::to_string_pretty(&v).unwrap())]))
    }

    #[tool(description = "Open a public HTTPS tunnel (built-in Cloudflare) to the mirror and /mcp, and return the links to give the user. Generates an access token if none. Same as CLI --tunnel / --tunnel-token.")]
    async fn tunnel_start(&self, Parameters(p): Parameters<TunnelStartP>) -> Result<CallToolResult, ErrorData> {
        let app = self.app.clone();
        self.manage("tunnel_start", json!({ "named": p.named_token.is_some() }), async move { app.tunnel_start(p.named_token, p.wait_s.unwrap_or(30)).await })
            .await
    }

    #[tool(description = "Close the public tunnel.")]
    async fn tunnel_stop(&self) -> Result<CallToolResult, ErrorData> {
        let app = self.app.clone();
        self.manage("tunnel_stop", json!({}), async move { app.tunnel_stop() }).await
    }

    #[tool(description = "Tunnel state and public URLs.")]
    async fn tunnel_status(&self) -> Result<CallToolResult, ErrorData> {
        let v = self.app.info().await;
        Ok(CallToolResult::success(vec![ContentBlock::text(serde_json::to_string_pretty(&v["tunnel"]).unwrap())]))
    }

    #[tool(description = "Change server settings at runtime: native mode (real installed Chrome, headful, nothing injected), connect to a running browser, headed window, sandbox, viewport, idle hand-back, mirror quality, Chrome path, stealth, session restore (CLI --native --connect --headed --no-sandbox --window --idle-release --jpeg-quality --chrome --stealth --no-restore).")]
    async fn server_settings(&self, Parameters(p): Parameters<SettingsP>) -> Result<CallToolResult, ErrorData> {
        let app = self.app.clone();
        let args = json!({ "headed": p.headed, "no_sandbox": p.no_sandbox, "window": p.window, "idle_release": p.idle_release,
                           "jpeg_quality": p.jpeg_quality, "chrome_path": p.chrome_path, "restore": p.restore,
                           "native": p.native, "stealth": p.stealth, "connect": p.connect });
        self.manage("server_settings", args, async move { app.apply_settings(p).await }).await
    }

    #[tool(description = "Set, rotate or clear the access token for /mcp and the mirror (CLI --token). Connected remote agents must be updated with the new token.")]
    async fn server_set_token(&self, Parameters(p): Parameters<TokenP>) -> Result<CallToolResult, ErrorData> {
        let app = self.app.clone();
        self.manage("server_set_token", json!({ "clear": p.clear }), async move { app.set_token(p.token, p.clear.unwrap_or(false)) }).await
    }

    #[tool(description = "Set the public base URL used in mirror/MCP links (CLI --public-url), e.g. behind your own reverse proxy.")]
    async fn server_set_public_url(&self, Parameters(p): Parameters<PublicUrlP>) -> Result<CallToolResult, ErrorData> {
        let app = self.app.clone();
        self.manage("server_set_public_url", json!({ "url": p.url }), async move {
            let u = p.url.trim().trim_end_matches('/').to_string();
            app.cfg.update(|s| s.public_url = (!u.is_empty()).then(|| u.clone()));
            app.cfg.persist()?;
            if u.is_empty() { app.set_public_base(&app.local_base.clone()) } else { app.set_public_base(&u) }
            Ok(format!("links now use {}\nmirror: {}\nmcp: {}", app.base(), app.mirror_url(), app.mcp_url()))
        })
        .await
    }

    #[tool(description = "Also serve MCP (/mcp) + mirror on another address, e.g. 0.0.0.0:7878 for LAN/VPS access (CLI --http). Non-loopback addresses require a token (generated if missing).")]
    async fn server_listen(&self, Parameters(p): Parameters<ListenP>) -> Result<CallToolResult, ErrorData> {
        let app = self.app.clone();
        self.manage("server_listen", json!({ "addr": p.addr }), async move { app.listen(&p.addr).await }).await
    }

    #[tool(description = "Stop an extra listener started with server_listen.")]
    async fn server_unlisten(&self, Parameters(p): Parameters<ListenP>) -> Result<CallToolResult, ErrorData> {
        let app = self.app.clone();
        self.manage("server_unlisten", json!({ "addr": p.addr }), async move {
            match app.listeners.lock().remove(&p.addr) {
                Some(h) => { h.abort(); Ok(format!("stopped listening on {}", p.addr)) }
                None => Err(anyhow!("not listening on {}", p.addr)),
            }
        })
        .await
    }

    #[tool(description = "Extract (built-in) or download Chrome now and report its path and version (CLI --install-chrome).")]
    async fn chrome_install(&self) -> Result<CallToolResult, ErrorData> {
        let app = self.app.clone();
        self.manage("chrome_install", json!({}), async move {
            let p = app.mgr.exe().await?;
            let ver = std::process::Command::new(&p).arg("--version").output().ok()
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).filter(|v| !v.is_empty()).unwrap_or_else(|| "?".into());
            Ok(format!("{}\n{} ({})", p.display(), ver, if crate::chrome::is_embedded() && app.cfg.chrome().is_none() { "built-in" } else { "external/downloaded" }))
        })
        .await
    }

    #[tool(description = "Update this server binary to the latest GitHub release (same OS/CPU, full/lite), SHA256-verified (CLI `update`). The new version runs after the server restarts.")]
    async fn server_update(&self, Parameters(p): Parameters<UpdateP>) -> Result<CallToolResult, ErrorData> {
        self.manage("server_update", json!({ "check_only": p.check_only, "force": p.force }), async move {
            if p.check_only.unwrap_or(false) {
                let c = crate::update::check().await?;
                Ok(format!("current {} · latest {} · {}", c.current, c.latest, if c.available { "update available" } else { "up to date" }))
            } else {
                crate::update::update(p.force.unwrap_or(false)).await
            }
        })
        .await
    }

    #[tool(description = "List agent apps this server can be connected to (Claude, ChatGPT, Codex, Cursor, VS Code, Gemini, …) and which are installed on the server machine (CLI `agents`).")]
    async fn agent_list(&self) -> Result<CallToolResult, ErrorData> {
        Ok(CallToolResult::success(vec![ContentBlock::text(crate::setup::list())]))
    }

    #[tool(description = "Show the MCP config or setup steps for an agent app, without changing anything (CLI `config`). For chatgpt / claude-web this returns the steps with this server's public URL when a tunnel is active.")]
    async fn agent_config(&self, Parameters(p): Parameters<AgentP>) -> Result<CallToolResult, ErrorData> {
        let app = self.app.clone();
        self.manage("agent_config", json!({ "agent": p.agent, "url": p.url }), async move { app.agent_setup(p, false) }).await
    }

    #[tool(description = "Write this server into an agent app's MCP config on the server machine (CLI `install`). Use agent \"all\" for every detected app.")]
    async fn agent_install(&self, Parameters(p): Parameters<AgentP>) -> Result<CallToolResult, ErrorData> {
        let app = self.app.clone();
        self.manage("agent_install", json!({ "agent": p.agent, "url": p.url }), async move { app.agent_setup(p, true) }).await
    }

    // ---------- meta
    #[tool(description = "URL of the live mirror where the human watches (and can take over) this browser. If it is a 127.0.0.1 address the user can't open it from another device: call tunnel_start to get a public link.")]
    async fn mirror_url(&self) -> Result<CallToolResult, ErrorData> {
        let u = self.app.mirror_url();
        let hint = if u.contains("://127.0.0.1") || u.contains("://localhost") {
            "\n(local only — reachable from this machine. For a link the user can open on their phone or another computer, call tunnel_start.)"
        } else {
            ""
        };
        Ok(CallToolResult::success(vec![ContentBlock::text(format!("{u}{hint}"))]))
    }

    #[tool(description = "Whether a human currently controls the current session.")]
    async fn human_status(&self) -> Result<CallToolResult, ErrorData> {
        let human = match self.app.mgr.current_session_id().and_then(|id| self.app.mgr.session(&id)) {
            Some(s) => s.control.is_human(),
            None => false,
        };
        Ok(CallToolResult::success(vec![ContentBlock::text(if human { "human in control" } else { "agent in control" })]))
    }
}

#[tool_handler]
impl ServerHandler for BrowserMcp {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(rmcp::model::Implementation::new("browser-use-mcp", env!("CARGO_PKG_VERSION")))
            .with_instructions(
            "Browser automation with a built-in Chrome. Workflow: navigate → snapshot (numbered refs) → click/type by ref. \
             A human may watch live in the mirror (see mirror_url) and take over at any moment; your calls then wait \
             and resume automatically. When a result starts with [human], re-snapshot before continuing. \
             Use session_create with a profile for persistent logins, or incognito:true for a throwaway context. \
             When the user wants to watch or take over from their own device, call tunnel_start and give them the mirror link. \
             Every CLI option is also a tool (server_settings, server_listen, server_set_token, tunnel_*, agent_*).",
        )
    }
}
