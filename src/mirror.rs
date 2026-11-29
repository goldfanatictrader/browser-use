//! Mirror: live screencast + action timeline + seamless human takeover (desktop & mobile).
use crate::{App, control::Touch, input, js};
use axum::{
    Router,
    extract::{
        Query, State,
        ws::{Message, WebSocket, WebSocketUpgrade},
    },
    http::{HeaderMap, StatusCode, header},
    response::{Html, IntoResponse, Redirect, Response},
    routing::get,
};
use base64::Engine;
use chromiumoxide::cdp::browser_protocol::{
    input::DispatchMouseEventType,
    page::{CaptureScreenshotFormat, NavigateParams},
};
use chromiumoxide::page::ScreenshotParams;
use futures::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::{collections::HashMap, sync::Arc, time::Duration};
use tokio::sync::{broadcast::error::RecvError, mpsc};

const INDEX: &str = include_str!("../web/index.html");
const COOKIE: &str = "bum_token";

pub fn router(app: Arc<App>) -> Router {
    Router::new()
        .route("/", get(index))
        .route("/ws", get(ws))
        .route("/api/state", get(api_state))
        .route("/healthz", get(|| async { "ok" }))
        .route("/files/{name}", get(file))
        .with_state(app)
}

pub fn authorized(app: &App, headers: &HeaderMap, q: &HashMap<String, String>) -> bool {
    let host = headers.get(header::HOST).and_then(|v| v.to_str().ok()).unwrap_or("");
    let h = host.rsplit_once(':').map(|(h, _)| h).unwrap_or(host);
    let loopback_host = matches!(h, "127.0.0.1" | "localhost" | "[::1]" | "");
    // Requests relayed by the Cloudflare tunnel always carry cf-* headers, even though they arrive from 127.0.0.1.
    let via_proxy = headers.keys().any(|k| k.as_str().starts_with("cf-") || k == "x-forwarded-for");
    let local = loopback_host && !via_proxy;

    let tok = app.cfg.token();
    let Some(tok) = tok.as_deref() else {
        // no token: local only (+ LAN IP literals), which also blocks DNS-rebinding from web pages
        return local || h.starts_with("192.168.") || h.starts_with("10.");
    };
    if local {
        return true; // this machine (the agent's own MCP client, a local mirror tab)
    }
    if q.get("token").map(|t| t == tok).unwrap_or(false) {
        return true;
    }
    if let Some(a) = headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok())
        && a.strip_prefix("Bearer ").map(|t| t == tok).unwrap_or(false)
    {
        return true;
    }
    headers
        .get(header::COOKIE)
        .and_then(|v| v.to_str().ok())
        .map(|c| c.split(';').any(|kv| kv.trim() == format!("{COOKIE}={tok}")))
        .unwrap_or(false)
}

async fn index(State(app): State<Arc<App>>, headers: HeaderMap, Query(q): Query<HashMap<String, String>>) -> Response {
    if !authorized(&app, &headers, &q) {
        return (StatusCode::UNAUTHORIZED, Html("<h3>Unauthorized — open the mirror link that includes <code>?token=</code></h3>"))
            .into_response();
    }
    if let (Some(tok), Some(_)) = (app.cfg.token(), q.get("token")) {
        let cookie = format!("{COOKIE}={tok}; Path=/; HttpOnly; SameSite=Lax; Max-Age=31536000");
        return ([(header::SET_COOKIE, cookie)], Redirect::to("/")).into_response();
    }
    ([(header::CACHE_CONTROL, "no-store")], Html(INDEX)).into_response()
}

async fn file(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    axum::extract::Path(name): axum::extract::Path<String>,
) -> Response {
    if !authorized(&app, &headers, &q) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    if name.contains('/') || name.contains('\\') || name.contains("..") {
        return StatusCode::BAD_REQUEST.into_response();
    }
    match tokio::fs::read(app.mgr.downloads_dir().join(&name)).await {
        Ok(b) => ([(header::CONTENT_DISPOSITION, format!("attachment; filename=\"{name}\""))], b).into_response(),
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn api_state(State(app): State<Arc<App>>, headers: HeaderMap, Query(q): Query<HashMap<String, String>>) -> Response {
    if !authorized(&app, &headers, &q) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    axum::Json(app.mgr.state().await).into_response()
}

async fn ws(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    up: WebSocketUpgrade,
) -> Response {
    if !authorized(&app, &headers, &q) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    up.on_upgrade(move |s| async move {
        if let Err(e) = ws_loop(app, s).await {
            tracing::debug!("mirror ws closed: {e:#}");
        }
    })
}

fn frame_msg(tab: &str, meta: &Value, jpeg: &[u8]) -> Message {
    let header = json!({ "tab": tab, "meta": meta }).to_string();
    let mut buf = Vec::with_capacity(4 + header.len() + jpeg.len());
    buf.extend_from_slice(&(header.len() as u32).to_le_bytes());
    buf.extend_from_slice(header.as_bytes());
    buf.extend_from_slice(jpeg);
    Message::Binary(buf.into())
}

async fn ws_loop(app: Arc<App>, socket: WebSocket) -> anyhow::Result<()> {
    let (mut tx, mut rx) = socket.split();
    let mut events = app.mgr.bus.events.subscribe();
    let mut frames = app.mgr.bus.frames.subscribe();
    let (private_tx, mut private_rx) = mpsc::unbounded_channel::<Message>();

    let mut recent = app.db.recent_actions(150).unwrap_or_default();
    recent.reverse();
    let hello = json!({
        "t": "hello", "state": app.mgr.state().await, "actions": recent,
        "idle_release_ms": app.cfg.idle_release().as_millis() as u64,
        "embedded_chrome": crate::chrome::is_embedded(),
        "downloads": app.mgr.downloads(),
        "token": app.cfg.token().is_some(),
    });
    tx.send(Message::Text(hello.to_string().into())).await?;

    let mut watched: Option<String> = None;
    let res: anyhow::Result<()> = async {
        loop {
            tokio::select! {
                ev = events.recv() => match ev {
                    Ok(v) => tx.send(Message::Text(v.to_string().into())).await?,
                    Err(RecvError::Lagged(_)) => continue,
                    Err(RecvError::Closed) => break,
                },
                fr = frames.recv() => match fr {
                    Ok(f) => if watched.as_deref() == Some(f.tab.as_str()) {
                        tx.send(frame_msg(&f.tab, &f.meta, &f.jpeg)).await?;
                    },
                    Err(RecvError::Lagged(_)) => continue,
                    Err(RecvError::Closed) => break,
                },
                m = private_rx.recv() => if let Some(m) = m { tx.send(m).await? },
                msg = rx.next() => {
                    let Some(msg) = msg else { break };
                    let msg = msg?;
                    let Message::Text(t) = msg else { continue };
                    let Ok(v) = serde_json::from_str::<Value>(&t) else { continue };
                    if let Err(e) = handle(&app, &v, &mut watched, &private_tx).await {
                        let _ = private_tx.send(Message::Text(json!({ "t": "error", "msg": format!("{e:#}") }).to_string().into()));
                    }
                }
            }
        }
        Ok(())
    }
    .await;
    if let Some(w) = watched {
        app.mgr.unwatch(&w).await;
    }
    res
}

fn f(v: &Value, k: &str) -> f64 {
    v[k].as_f64().unwrap_or(0.0)
}

async fn handle(
    app: &Arc<App>,
    v: &Value,
    watched: &mut Option<String>,
    out: &mpsc::UnboundedSender<Message>,
) -> anyhow::Result<()> {
    let m = &app.mgr;
    let t = v["t"].as_str().unwrap_or("");
    let tab_id = v["tab"].as_str().map(String::from).or_else(|| watched.clone());

    match t {
        "watch" => {
            let new = v["tab"].as_str().map(String::from);
            if let Some(t) = new.as_deref().and_then(|id| m.tab(id))
                && let Some(d) = t.log.dialog()
            {
                let _ = out.send(Message::Text(json!({ "t": "dialog", "tab": t.id, "dialog": d }).to_string().into()));
            }
            if *watched == new {
                return Ok(());
            }
            if let Some(old) = watched.take() {
                m.unwatch(&old).await;
            }
            if let Some(id) = new {
                m.watch(&id).await?;
                *watched = Some(id.clone());
                // immediate first frame so switching feels instant
                if let Some(tab) = m.tab(&id)
                    && tab.log.dialog().is_none()
                {
                    let shot = tab
                        .page
                        .screenshot(ScreenshotParams::builder().format(CaptureScreenshotFormat::Jpeg).quality(70).build())
                        .await;
                    let vp: Option<Value> = tab.page.evaluate("[innerWidth, innerHeight]").await.ok().and_then(|r| r.into_value().ok());
                    if let (Ok(jpeg), Some(vp)) = (shot, vp) {
                        let meta = json!({ "w": vp[0], "h": vp[1], "top": 0, "scale": 1 });
                        let _ = out.send(frame_msg(&id, &meta, &jpeg));
                    }
                    if let Ok(r) = tab.page.evaluate(js::EDITABLES).await
                        && let Some(map) = r.value()
                    {
                        let _ = out.send(Message::Text(json!({ "t": "editables", "tab": id, "map": map }).to_string().into()));
                    }
                }
            }
        }
        "handback" => {
            let sid = v["session"].as_str().map(String::from).or_else(|| tab_id.as_deref().and_then(|t| m.session_of_tab(t)).map(|s| s.id.clone()));
            if let Some(s) = sid.and_then(|id| m.session(&id)) {
                m.release_if_idle(&s, true).await;
            }
        }
        "tab_select" => {
            if let Some(id) = &tab_id {
                m.select_tab(id).await?;
            }
        }
        "session_select" => {
            if let Some(id) = v["session"].as_str() {
                m.select_session(id)?;
                m.push_state().await;
            }
        }
        "tab_new" => {
            let s = match v["session"].as_str().and_then(|id| m.session(id)) {
                Some(s) => s,
                None => m.ensure_session().await?,
            };
            m.human_touch(&s, Touch::Click);
            let url = v["url"].as_str().unwrap_or("about:blank");
            m.new_tab(&s, url, false).await?;
            m.log(&s.id, None, "human", "tab_new", json!({ "url": url }), "", true, 0, None);
        }
        "tab_close" => {
            if let Some(id) = &tab_id {
                if let Some(s) = m.session_of_tab(id) {
                    m.human_touch(&s, Touch::Click);
                    m.log(&s.id, Some(id), "human", "tab_close", json!({}), "", true, 0, None);
                }
                m.close_tab(id).await?;
            }
        }
        "session_new" => {
            let incognito = v["incognito"].as_bool().unwrap_or(false);
            let profile = v["profile"].as_str().map(String::from);
            let s = m.create_session(profile, incognito, None, None, vec![]).await?;
            m.log(&s.id, None, "human", "session_create", json!({ "incognito": incognito }), "", true, 0, None);
        }
        "session_close" => {
            if let Some(id) = v["session"].as_str() {
                m.close_session(id).await?;
            }
        }
        _ => {
            // input & navigation: all of these are human takeover events
            let Some(id) = tab_id else { return Ok(()) };
            let Some(tab) = m.tab(&id) else { return Ok(()) };
            let Some(s) = m.session_of_tab(&id) else { return Ok(()) };
            let page = &tab.page;
            match t {
                "mouse" => {
                    let kind = v["type"].as_str().unwrap_or("");
                    let (x, y) = (f(v, "x"), f(v, "y"));
                    let btn = input::button(v["button"].as_str().unwrap_or("left"));
                    let buttons = v["buttons"].as_i64().unwrap_or(0);
                    let clicks = v["clicks"].as_i64().unwrap_or(1);
                    let mods = v["mods"].as_i64().unwrap_or(0);
                    match kind {
                        "move" => {
                            // hover moves only matter once the human holds control
                            if !s.control.is_human() && buttons == 0 {
                                return Ok(());
                            }
                            m.human_touch(&s, Touch::Move);
                            input::mouse(page, DispatchMouseEventType::MouseMoved, x, y, btn, buttons, 0, (0., 0.), mods).await?;
                        }
                        "down" => {
                            m.human_touch(&s, Touch::Click);
                            input::mouse(page, DispatchMouseEventType::MouseMoved, x, y, input::button("none"), 0, 0, (0., 0.), mods).await?;
                            input::mouse(page, DispatchMouseEventType::MousePressed, x, y, btn, buttons.max(1), clicks, (0., 0.), mods).await?;
                        }
                        "up" => {
                            m.human_touch(&s, Touch::Move);
                            input::mouse(page, DispatchMouseEventType::MouseReleased, x, y, btn, 0, clicks, (0., 0.), mods).await?;
                            if v["log"].as_bool().unwrap_or(true) {
                                let name = if clicks >= 2 { "dblclick" } else if v["button"] == "right" { "right_click" } else { "click" };
                                m.log(&s.id, Some(&id), "human", name, json!({ "x": x.round(), "y": y.round() }), "", true, 0, Some((x, y)));
                            }
                            // tell this client whether a text field got focus (keyboard fallback)
                            let page = page.clone();
                            let out = out.clone();
                            let id2 = id.clone();
                            tokio::spawn(async move {
                                tokio::time::sleep(Duration::from_millis(120)).await;
                                let el: Value = page.evaluate(js::FOCUSED).await.ok().and_then(|r| r.into_value().ok()).unwrap_or(Value::Null);
                                let _ = out.send(Message::Text(json!({ "t": "focus", "tab": id2, "el": el }).to_string().into()));
                            });
                        }
                        "wheel" => {
                            m.human_touch(&s, Touch::Scroll);
                            input::mouse(page, DispatchMouseEventType::MouseWheel, x, y, input::button("none"), 0, 0, (f(v, "dx"), f(v, "dy")), mods)
                                .await?;
                        }
                        _ => {}
                    }
                }
                "key" => {
                    let down = v["type"] == "down";
                    let key = v["key"].as_str().unwrap_or("").to_string();
                    if key.is_empty() {
                        return Ok(());
                    }
                    if down {
                        m.human_touch(&s, Touch::Key);
                    }
                    let mut d = input::key_def(&key);
                    if let Some(c) = v["code"].as_str().filter(|c| !c.is_empty()) {
                        d.code = c.to_string();
                    }
                    if let Some(kc) = v["keyCode"].as_i64().filter(|k| *k > 0) {
                        d.key_code = kc;
                    }
                    input::key_event(page, down, &d, v["mods"].as_i64().unwrap_or(0)).await?;
                }
                "text" => {
                    let text = v["text"].as_str().unwrap_or("");
                    if !text.is_empty() {
                        m.human_touch(&s, Touch::Chars(text.chars().count() as u32));
                        input::insert_text(page, text).await?;
                    }
                }
                "del" => {
                    let n = v["n"].as_u64().unwrap_or(1).min(500);
                    m.human_touch(&s, Touch::Key);
                    for _ in 0..n {
                        input::press_combo(page, "Backspace").await?;
                    }
                }
                "nav" => {
                    let mut url = v["url"].as_str().unwrap_or("").trim().to_string();
                    if url.is_empty() {
                        return Ok(());
                    }
                    if !url.contains("://") && !url.starts_with("about:") {
                        url = if url.contains('.') && !url.contains(' ') {
                            format!("https://{url}")
                        } else {
                            format!("https://www.google.com/search?q={}", urlencode(&url))
                        };
                    }
                    m.human_touch(&s, Touch::Nav(url.clone()));
                    m.log(&s.id, Some(&id), "human", "navigate", json!({ "url": url }), "", true, 0, None);
                    let p = page.clone();
                    tokio::spawn(async move {
                        let _ = p.goto(NavigateParams::new(url)).await;
                    });
                }
                "back" | "forward" | "reload" => {
                    m.human_touch(&s, Touch::Nav(t.to_string()));
                    m.log(&s.id, Some(&id), "human", t, json!({}), "", true, 0, None);
                    let js = match t {
                        "back" => "history.back()",
                        "forward" => "history.forward()",
                        _ => "location.reload()",
                    };
                    page.evaluate(js).await?;
                }
                "kick" => m.kick_cast(&id).await,
                "dialog" => {
                    m.human_touch(&s, Touch::Click);
                    let accept = v["accept"].as_bool().unwrap_or(false);
                    let mut cmd = chromiumoxide::cdp::browser_protocol::page::HandleJavaScriptDialogParams::new(accept);
                    cmd.prompt_text = v["text"].as_str().map(String::from);
                    page.execute(cmd).await?;
                    *tab.log.dialog.lock() = None;
                    m.log(&s.id, Some(&id), "human", "handle_dialog", json!({ "accept": accept }), "", true, 0, None);
                }
                _ => {}
            }
        }
    }
    Ok(())
}

fn urlencode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            b' ' => "+".into(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

#[allow(dead_code)]
fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}
