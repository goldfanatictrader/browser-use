//! Chrome instances (one per profile), sessions, tabs, windows, screencast hubs.
use crate::{
    Config,
    control::{Control, Touch},
    db::{Db, SessionRow, now_ms},
    js,
};
use anyhow::{Result, anyhow, bail};
use base64::Engine;
use chromiumoxide::{
    Browser, BrowserConfig, Page,
    cdp::browser_protocol::{
        browser::{BrowserContextId, CloseParams, GetWindowForTargetParams},
        page::{
            EventScreencastFrame, ScreencastFrameAckParams, StartScreencastFormat, StartScreencastParams,
            StopScreencastParams,
        },
        target::{CreateBrowserContextParams, CreateTargetParams, EventTargetCreated, EventTargetDestroyed, GetTargetsParams, TargetId},
    },
};
use futures::StreamExt;
use parking_lot::{Mutex, RwLock};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Weak},
    time::{Duration, Instant},
};
use tokio::sync::broadcast;

#[derive(Clone)]
pub struct Frame {
    pub tab: String,
    pub jpeg: Arc<Vec<u8>>,
    pub meta: Value,
}

#[derive(Clone)]
pub struct Bus {
    pub events: broadcast::Sender<Arc<Value>>,
    pub frames: broadcast::Sender<Frame>,
}

impl Bus {
    pub fn new() -> Self {
        Self { events: broadcast::channel(1024).0, frames: broadcast::channel(4).0 }
    }
    pub fn emit(&self, v: Value) {
        let _ = self.events.send(Arc::new(v));
    }
}

pub struct Instance {
    pub key: String,
    /// attached to an external browser (connect mode): never closed or restarted by us
    pub external: bool,
    /// native mode: installed Chrome spawned by us without automation flags
    pub native: bool,
    child: Option<std::sync::Mutex<std::process::Child>>,
    pub browser: Browser,
    /// headless UA with "HeadlessChrome" replaced (sites block the headless token)
    pub ua: Option<String>,
    /// host:port of Chrome's DevTools HTTP endpoint (for the DevTools proxy)
    pub devtools: String,
    tmp_dir: Option<PathBuf>,
}

pub struct Session {
    pub id: String,
    pub profile: String,
    pub incognito: bool,
    pub label: Option<String>,
    pub context_id: Option<BrowserContextId>,
    pub instance: Arc<Instance>,
    pub tabs: RwLock<Vec<String>>,
    pub current: RwLock<Option<String>>,
    pub control: Control,
}

pub struct Tab {
    pub id: String,
    pub session_id: String,
    pub page: Page,
    pub window_id: Option<i64>,
    pub log: Arc<crate::tablog::TabLog>,
}

struct Cast {
    viewers: usize,
    task: tokio::task::JoinHandle<()>,
}

pub struct Manager {
    pub cfg: Arc<Config>,
    pub db: Db,
    pub bus: Bus,
    me: Weak<Manager>,
    exe: tokio::sync::Mutex<Option<(Option<PathBuf>, PathBuf)>>,
    /// set after a launch needed container-safe flags (no /dev/shm, no sandbox, no zygote)
    safe_mode: std::sync::atomic::AtomicBool,
    instances: tokio::sync::Mutex<HashMap<String, Arc<Instance>>>,
    sessions: RwLock<HashMap<String, Arc<Session>>>,
    order: RwLock<Vec<String>>,
    tabs: RwLock<HashMap<String, Arc<Tab>>>,
    current_session: RwLock<Option<String>>,
    casts: Mutex<HashMap<String, Cast>>,
    create_lock: tokio::sync::Mutex<()>,
    last_state: Mutex<String>,
    downloads: Mutex<Vec<Value>>,
}

const INCOGNITO_KEY: &str = "__incognito";
pub const CONNECTED_KEY: &str = "__connected";
pub const CONNECTED_PROFILE: &str = "connected";

impl Manager {
    pub fn new(cfg: Arc<Config>, db: Db, bus: Bus) -> Arc<Self> {
        Arc::new_cyclic(|me| Self {
            cfg,
            db,
            bus,
            me: me.clone(),
            exe: Default::default(),
            safe_mode: Default::default(),
            instances: Default::default(),
            sessions: Default::default(),
            order: Default::default(),
            tabs: Default::default(),
            current_session: Default::default(),
            casts: Default::default(),
            create_lock: Default::default(),
            last_state: Default::default(),
            downloads: Default::default(),
        })
    }

    fn me(&self) -> Arc<Manager> {
        self.me.upgrade().expect("manager alive")
    }

    /// Chrome executable for the current `chrome` setting (re-resolved when the setting changes).
    pub async fn exe(&self) -> Result<PathBuf> {
        let want = self.cfg.chrome();
        let mut g = self.exe.lock().await;
        if let Some((k, p)) = g.as_ref()
            && *k == want
        {
            return Ok(p.clone());
        }
        let p = crate::chrome::resolve(&self.cfg.data_dir, want.clone()).await?;
        *g = Some((want, p.clone()));
        Ok(p)
    }

    pub fn safe_mode(&self) -> bool {
        self.safe_mode.load(std::sync::atomic::Ordering::Relaxed)
    }

    // ---------------------------------------------------------------- instances

    pub fn connected(&self) -> bool {
        self.cfg.connect().is_some()
    }

    async fn instance(&self, profile: &str, incognito: bool) -> Result<Arc<Instance>> {
        if let Some(url) = self.cfg.connect() {
            return self.connected_instance(&url).await;
        }
        if self.cfg.native() {
            return self.native_instance(profile).await;
        }
        let key = if incognito { INCOGNITO_KEY.to_string() } else { profile.to_string() };
        let mut map = self.instances.lock().await;
        if let Some(i) = map.get(&key) {
            return Ok(i.clone());
        }
        let exe = self.exe().await?;
        let (udd, tmp) = if incognito {
            let d = self.cfg.data_dir.join("tmp").join(format!("incognito-{}", uuid::Uuid::new_v4()));
            (d.clone(), Some(d))
        } else {
            (self.cfg.data_dir.join("profiles").join(profile), None)
        };
        std::fs::create_dir_all(&udd)?;
        clear_stale_lock(&udd)?;
        let (w, h) = self.cfg.window();
        // Our own flag set (chromiumoxide's defaults add --enable-automation and --disable-extensions).
        let mut exts = if incognito { vec![] } else { self.db.extensions(profile).unwrap_or_default() };
        exts.insert(0, helper_extension(&self.cfg.data_dir)?);
        let mut b = BrowserConfig::builder()
            .chrome_executable(&exe)
            .user_data_dir(&udd)
            .viewport(None)
            .window_size(w, h)
            .launch_timeout(Duration::from_secs(60))
            .request_timeout(Duration::from_secs(60))
            .disable_default_args()
            .flags(&[
                "--disable-background-networking",
                "--disable-background-timer-throttling",
                "--disable-backgrounding-occluded-windows",
                "--disable-renderer-backgrounding",
                "--disable-breakpad",
                "--disable-client-side-phishing-detection",
                "--disable-default-apps",
                "--disable-dev-shm-usage",
                "--disable-hang-monitor",
                "--disable-ipc-flooding-protection",
                "--disable-prompt-on-repost",
                "--disable-sync",
                "--metrics-recording-only",
                "--no-first-run",
                "--no-default-browser-check",
                "--password-store=basic",
                "--use-mock-keychain",
                "--hide-crash-restore-bubble",
                "--force-color-profile=srgb",
                "--enable-unsafe-extension-debugging",
                "--disable-features=Translate,TranslateUI,MediaRouter,OptimizationHints,DisableLoadExtensionCommandLineSwitch,ExtensionManifestV2Unsupported,ExtensionManifestV2Disabled",
            ])
            .extensions([exts.join(",")]);
        if self.cfg.stealth() {
            b = b.flags(&["--disable-blink-features=AutomationControlled"]);
        }
        b = if self.cfg.headed() { b.with_head() } else { b.new_headless_mode() };
        if self.cfg.headed()
            && let Ok(Some(d)) = crate::native::display(w, h)
            && std::env::var("DISPLAY").map(|v| v.is_empty()).unwrap_or(true)
        {
            b = b.envs([("DISPLAY".to_string(), d)]);
        }
        let safe_args = ["--no-zygote", "--disable-gpu", "--disable-software-rasterizer", "--disable-dev-shm-usage"];
        let tmp_for_chrome = self.cfg.data_dir.join("tmp");
        let _ = std::fs::create_dir_all(&tmp_for_chrome);
        let envs: std::collections::HashMap<String, String> =
            [("TMPDIR".to_string(), tmp_for_chrome.to_string_lossy().to_string())].into();
        let b_safe = b.clone().no_sandbox().flags(&safe_args).envs(envs.clone());
        if self.cfg.no_sandbox() {
            b = b.no_sandbox();
        }
        if self.safe_mode() || !dev_shm_writable() {
            b = b_safe.clone();
            self.safe_mode.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        tracing::info!("launching Chrome for profile `{key}` ({})", exe.display());
        let (browser, mut handler) = match Browser::launch(b.build().map_err(|e| anyhow!(e))?).await {
            Ok(x) => x,
            Err(e) if !self.safe_mode() => {
                // containers (Codex cloud, Docker, CI): unwritable /dev/shm, no user namespaces, …
                let msg = e.to_string();
                tracing::warn!("Chrome failed to start ({}); retrying in container-safe mode", msg.lines().next().unwrap_or(""));
                clear_stale_lock(&udd)?;
                let r = Browser::launch(b_safe.build().map_err(|e| anyhow!(e))?).await;
                match r {
                    Ok(x) => {
                        self.safe_mode.store(true, std::sync::atomic::Ordering::Relaxed);
                        x
                    }
                    Err(e2) => return Err(anyhow!("launch Chrome: {e2}\n(first attempt: {msg})")),
                }
            }
            Err(e) => return Err(anyhow!("launch Chrome: {e}")),
        };
        let k2 = key.clone();
        tokio::spawn(async move {
            while let Some(ev) = handler.next().await {
                if let Err(e) = ev {
                    tracing::debug!("chrome[{k2}] handler: {e}");
                }
            }
            tracing::info!("chrome[{k2}] connection closed");
        });
        let devtools = browser
            .websocket_address()
            .trim_start_matches("ws://")
            .split('/')
            .next()
            .unwrap_or("")
            .to_string();
        let ua = if self.cfg.headed() || !self.cfg.stealth() {
            None
        } else {
            browser.user_agent().await.ok().map(|u| u.replace("HeadlessChrome", "Chrome"))
        };
        let inst = Arc::new(Instance { key: key.clone(), external: false, native: false, child: None, browser, ua, devtools, tmp_dir: tmp });
        self.spawn_target_watch(inst.clone()).await?;
        self.setup_downloads(&inst, None).await;
        map.insert(key, inst.clone());
        if !incognito {
            self.db.upsert_profile(profile)?;
        }
        Ok(inst)
    }

    /// Native mode: spawn the installed Chrome ourselves (no automation flags) and attach over CDP.
    /// Incognito sessions use a browser context inside the same Chrome.
    async fn native_instance(&self, profile: &str) -> Result<Arc<Instance>> {
        let mut map = self.instances.lock().await;
        if let Some(i) = map.get(profile) {
            return Ok(i.clone());
        }
        let exe = match self.cfg.chrome() {
            Some(p) => p,
            None => crate::native::system_chrome()
                .ok_or_else(|| anyhow!("native mode needs Google Chrome installed on this machine. {}", crate::native::install_hint()))?,
        };
        let udd = self.cfg.data_dir.join("native-profiles").join(profile);
        std::fs::create_dir_all(&udd)?;
        clear_stale_lock(&udd)?;
        let (w, h) = self.cfg.window();
        let disp = crate::native::display(w, h)?;
        let exts = self.db.extensions(profile).unwrap_or_default();
        let (exe2, udd2, disp2) = (exe.clone(), udd.clone(), disp.clone());
        let has_ext = !exts.is_empty();
        let sp = tokio::task::spawn_blocking(move || crate::native::spawn(&exe2, &udd2, (w, h), disp2, has_ext)).await??;
        chromiumoxide::handler::MINIMAL.store(true, std::sync::atomic::Ordering::Relaxed);
        let cfg = chromiumoxide::handler::HandlerConfig { ignore_https_errors: false, viewport: None, ..Default::default() };
        let (browser, mut handler) = Browser::connect_with_config(sp.ws.clone(), cfg).await.map_err(|e| anyhow!("attach to native Chrome: {e}"))?;
        let k2 = profile.to_string();
        tokio::spawn(async move {
            while let Some(ev) = handler.next().await {
                if let Err(e) = ev {
                    tracing::debug!("native[{k2}]: {e}");
                }
            }
            tracing::info!("native[{k2}] connection closed");
        });
        let devtools = sp.ws.trim_start_matches("ws://").split('/').next().unwrap_or("").to_string();
        tracing::info!(
            "native Chrome for `{profile}`: {} as {}{}",
            exe.display(),
            sp.as_user,
            disp.as_ref().map(|d| format!(" on DISPLAY {d}")).unwrap_or_default()
        );
        let inst = Arc::new(Instance {
            key: profile.to_string(),
            external: false,
            native: true,
            child: Some(std::sync::Mutex::new(sp.child)),
            browser,
            ua: None,
            devtools,
            tmp_dir: None,
        });
        self.spawn_target_watch(inst.clone()).await?;
        self.setup_downloads(&inst, None).await;
        for path in exts {
            let cmd = crate::emulate::Raw { method: "Extensions.loadUnpacked".into(), params: json!({ "path": path }) };
            if let Err(e) = inst.browser.execute(cmd).await {
                tracing::warn!("load extension {path}: {e}");
            }
        }
        map.insert(profile.to_string(), inst.clone());
        self.db.upsert_profile(profile)?;
        Ok(inst)
    }

    /// Connect mode: attach to the external browser once and share it between sessions.
    async fn connected_instance(&self, url: &str) -> Result<Arc<Instance>> {
        let mut map = self.instances.lock().await;
        if let Some(i) = map.get(CONNECTED_KEY) {
            return Ok(i.clone());
        }
        chromiumoxide::handler::MINIMAL.store(true, std::sync::atomic::Ordering::Relaxed);
        let cfg = chromiumoxide::handler::HandlerConfig { ignore_https_errors: false, viewport: None, ..Default::default() };
        let (browser, mut handler) = tokio::time::timeout(Duration::from_secs(20), Browser::connect_with_config(url.to_string(), cfg))
            .await
            .map_err(|_| anyhow!("timed out connecting to {url}"))?
            .map_err(|e| anyhow!("connect to {url}: {e} — is the browser running and its DevTools endpoint reachable?"))?;
        tokio::spawn(async move {
            while let Some(ev) = handler.next().await {
                if let Err(e) = ev {
                    tracing::debug!("connected browser: {e}");
                }
            }
            tracing::warn!("connection to the external browser closed");
        });
        let devtools = browser
            .websocket_address()
            .trim_start_matches("wss://")
            .trim_start_matches("ws://")
            .split('/')
            .next()
            .unwrap_or("")
            .to_string();
        tracing::info!("connected to external browser at {url}");
        let inst = Arc::new(Instance { key: CONNECTED_KEY.into(), external: true, native: false, child: None, browser, ua: None, devtools, tmp_dir: None });
        self.spawn_target_watch(inst.clone()).await?;
        map.insert(CONNECTED_KEY.into(), inst.clone());
        Ok(inst)
    }

    pub fn backend_name(&self) -> String {
        if let Some(u) = self.cfg.connect() {
            format!("connected browser ({u})")
        } else if self.cfg.native() {
            format!(
                "native Chrome ({})",
                self.cfg.chrome().or_else(crate::native::system_chrome).map(|p| p.display().to_string()).unwrap_or("not installed".into())
            )
        } else {
            "built-in Chrome".into()
        }
    }

    /// Backend changed (native/built-in/connect): close our browsers, detach external ones, forget sessions.
    pub async fn switch_backend(&self) {
        let insts: Vec<_> = self.instances.lock().await.drain().map(|(_, v)| v).collect();
        for i in &insts {
            if !i.external {
                let _ = tokio::time::timeout(Duration::from_secs(5), i.browser.execute(CloseParams::default())).await;
            }
        }
        drop(insts);
        let ids: Vec<String> = self.order.read().clone();
        for id in ids {
            if let Some(s) = self.sessions.write().remove(&id) {
                for t in s.tabs.read().iter() {
                    self.tabs.write().remove(t);
                    self.stop_cast(t);
                }
            }
            let _ = self.db.close_session(&id);
        }
        self.order.write().clear();
        *self.current_session.write() = None;
        chromiumoxide::handler::MINIMAL.store(self.cfg.native() || self.cfg.connect().is_some(), std::sync::atomic::Ordering::Relaxed);
        self.push_state().await;
    }

    /// Forget the external browser (connect mode switched or off) without closing it.
    pub async fn drop_connection(&self) {
        let inst = self.instances.lock().await.remove(CONNECTED_KEY);
        if inst.is_none() {
            return;
        }
        let ids: Vec<String> = self.sessions().iter().filter(|s| s.instance.external).map(|s| s.id.clone()).collect();
        for id in ids {
            if let Some(s) = self.sessions.write().remove(&id) {
                for t in s.tabs.read().iter() {
                    self.tabs.write().remove(t);
                    self.stop_cast(t);
                }
            }
            self.order.write().retain(|x| x != &id);
            let _ = self.db.close_session(&id);
        }
        *self.current_session.write() = self.order.read().last().cloned();
        self.push_state().await;
    }

    /// Adopt popups/new tabs opened by pages we own; drop tabs that died.
    async fn spawn_target_watch(&self, inst: Arc<Instance>) -> Result<()> {
        let mut created = inst.browser.event_listener::<EventTargetCreated>().await?;
        let mut destroyed = inst.browser.event_listener::<EventTargetDestroyed>().await?;
        let me = self.me.clone();
        let i2 = inst.clone();
        tokio::spawn(async move {
            while let Some(ev) = created.next().await {
                let Some(m) = me.upgrade() else { break };
                let info = &ev.target_info;
                if info.r#type != "page" {
                    continue;
                }
                let Some(opener) = info.opener_id.as_ref() else { continue };
                let owner = m.tabs.read().get(opener.as_ref()).map(|t| t.session_id.clone());
                let Some(sid) = owner else { continue };
                let tid = info.target_id.clone();
                let i3 = i2.clone();
                tokio::spawn(async move {
                    for _ in 0..50 {
                        if m.tabs.read().contains_key(tid.as_ref()) {
                            return;
                        }
                        if let Ok(p) = i3.browser.get_page(tid.clone()).await {
                            if let Some(s) = m.session(&sid) {
                                let _ = m.register_tab(&s, p, true).await;
                                m.log_system(&s.id, "popup", json!({ "tab": tid.as_ref() }));
                            }
                            return;
                        }
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                });
            }
        });
        let me = self.me.clone();
        tokio::spawn(async move {
            while let Some(ev) = destroyed.next().await {
                let Some(m) = me.upgrade() else { break };
                m.forget_tab(ev.target_id.as_ref());
            }
        });
        Ok(())
    }

    // ---------------------------------------------------------------- sessions

    pub fn session(&self, id: &str) -> Option<Arc<Session>> {
        self.sessions.read().get(id).cloned()
    }

    pub fn sessions(&self) -> Vec<Arc<Session>> {
        let s = self.sessions.read();
        self.order.read().iter().filter_map(|id| s.get(id).cloned()).collect()
    }

    pub fn tab(&self, id: &str) -> Option<Arc<Tab>> {
        self.tabs.read().get(id).cloned()
    }

    pub fn session_of_tab(&self, tab: &str) -> Option<Arc<Session>> {
        let sid = self.tabs.read().get(tab).map(|t| t.session_id.clone())?;
        self.session(&sid)
    }

    pub async fn create_session(
        &self,
        profile: Option<String>,
        incognito: bool,
        label: Option<String>,
        id: Option<String>,
        urls: Vec<String>,
    ) -> Result<Arc<Session>> {
        let profile = if self.connected() { CONNECTED_PROFILE.to_string() } else { profile.unwrap_or_else(|| "default".into()) };
        if !self.connected() {
            validate_profile(&profile)?;
        }
        let inst = self.instance(&profile, incognito).await?;
        let context_id = if incognito {
            let id = inst.browser.create_browser_context(CreateBrowserContextParams::default()).await.map_err(|e| {
                if inst.external {
                    anyhow!("the connected browser does not support incognito contexts ({e})")
                } else {
                    anyhow!(e)
                }
            })?;
            self.setup_downloads(&inst, Some(id.clone())).await;
            Some(id)
        } else {
            None
        };
        let id = id.unwrap_or_else(|| format!("s-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]));
        let s = Arc::new(Session {
            id: id.clone(),
            profile: profile.clone(),
            incognito,
            label: label.clone(),
            context_id,
            instance: inst.clone(),
            tabs: Default::default(),
            current: Default::default(),
            control: Control::default(),
        });
        self.sessions.write().insert(id.clone(), s.clone());
        self.order.write().push(id.clone());
        self.db.insert_session(&SessionRow { id: id.clone(), profile, incognito, label })?;
        *self.current_session.write() = Some(id.clone());

        // Adopt the instance's initial blank tab if nobody owns it, else open fresh tabs.
        let mut opened = false;
        if inst.external && !incognito {
            // connect mode: the browser's existing tabs belong to this session
            for p in inst.browser.pages().await.unwrap_or_default() {
                if self.tabs.read().contains_key(p.target_id().as_ref()) {
                    continue;
                }
                self.register_tab(&s, p, true).await?;
                opened = true;
            }
            if opened && !urls.is_empty() {
                self.new_tab(&s, &urls[0], false).await?;
            }
        }
        if !opened && !incognito && urls.len() <= 1 {
            for p in inst.browser.pages().await.unwrap_or_default() {
                let tid = p.target_id().as_ref().to_string();
                if self.tabs.read().contains_key(&tid) {
                    continue;
                }
                if let Some(u) = urls.first() {
                    p.goto(u.as_str()).await.ok();
                }
                self.register_tab(&s, p, true).await?;
                opened = true;
                break;
            }
        }
        if !opened {
            if urls.is_empty() {
                self.new_tab(&s, "about:blank", false).await?;
            }
            for u in &urls {
                self.new_tab(&s, u, false).await?;
            }
        }
        self.push_state().await;
        Ok(s)
    }

    /// The session tools act on: current session, or a fresh `default` one.
    pub async fn ensure_session(&self) -> Result<Arc<Session>> {
        let _g = self.create_lock.lock().await;
        if let Some(id) = self.current_session.read().clone()
            && let Some(s) = self.session(&id)
        {
            return Ok(s);
        }
        if let Some(s) = self.sessions().into_iter().next() {
            *self.current_session.write() = Some(s.id.clone());
            return Ok(s);
        }
        self.create_session(None, false, None, None, vec![]).await
    }

    pub fn select_session(&self, id: &str) -> Result<Arc<Session>> {
        let s = self.session(id).ok_or_else(|| anyhow!("no session {id}"))?;
        *self.current_session.write() = Some(id.into());
        Ok(s)
    }

    pub fn current_session_id(&self) -> Option<String> {
        self.current_session.read().clone()
    }

    pub async fn close_session(&self, id: &str) -> Result<()> {
        let s = self.sessions.write().remove(id).ok_or_else(|| anyhow!("no session {id}"))?;
        self.order.write().retain(|x| x != id);
        let tabs: Vec<_> = s.tabs.read().clone();
        for t in tabs {
            let tab = self.tabs.write().remove(&t);
            if let Some(tab) = tab {
                let _ = tab.page.clone().close().await;
            }
            self.stop_cast(&t);
        }
        if let Some(ctx) = &s.context_id {
            let _ = s.instance.browser.dispose_browser_context(ctx.clone()).await;
        }
        self.db.close_session(id)?;
        {
            let mut cur = self.current_session.write();
            if cur.as_deref() == Some(id) {
                *cur = self.order.read().last().cloned();
            }
        }
        self.push_state().await;
        Ok(())
    }

    /// Re-open persistent sessions from the previous run.
    pub async fn restore(&self) -> Result<()> {
        for row in self.db.open_sessions()? {
            if row.incognito {
                self.db.close_session(&row.id)?;
                continue;
            }
            let urls = self.db.take_open_tab_urls(&row.id)?;
            let urls: Vec<String> = urls.into_iter().filter(|u| !u.is_empty()).collect();
            match self.create_session(Some(row.profile.clone()), false, row.label.clone(), Some(row.id.clone()), urls).await {
                Ok(_) => tracing::info!("restored session {} (profile {})", row.id, row.profile),
                Err(e) => tracing::warn!("could not restore session {}: {e:#}", row.id),
            }
        }
        Ok(())
    }

    // ---------------------------------------------------------------- tabs

    pub async fn new_tab(&self, s: &Arc<Session>, url: &str, new_window: bool) -> Result<Arc<Tab>> {
        let mut p = CreateTargetParams::new(url);
        p.browser_context_id = s.context_id.clone();
        if new_window {
            p.new_window = Some(true);
        }
        let page = s.instance.browser.new_page(p).await?;
        self.register_tab(s, page, true).await
    }

    async fn register_tab(&self, s: &Arc<Session>, page: Page, make_current: bool) -> Result<Arc<Tab>> {
        let tid: TargetId = page.target_id().clone();
        let window_id = s
            .instance
            .browser
            .execute(GetWindowForTargetParams::builder().target_id(tid.clone()).build())
            .await
            .ok()
            .map(|r| *r.result.window_id.inner());
        let id = tid.as_ref().to_string();
        let log = crate::tablog::TabLog::attach(&page, &id, self.bus.clone()).await;
        if self.cfg.stealth() && !s.instance.external && !s.instance.native {
            if let Some(ua) = &s.instance.ua {
                let _ = page.set_user_agent(ua.as_str()).await;
            }
            let _ = page
                .evaluate_on_new_document("Object.defineProperty(Navigator.prototype, 'webdriver', { get: () => undefined });")
                .await;
        }
        let tab = Arc::new(Tab { id: id.clone(), session_id: s.id.clone(), page, window_id, log });
        self.tabs.write().insert(id.clone(), tab.clone());
        {
            let mut t = s.tabs.write();
            if !t.contains(&id) {
                t.push(id.clone());
            }
        }
        if make_current {
            *s.current.write() = Some(id.clone());
        }
        let url = tab.page.url().await.ok().flatten().unwrap_or_default();
        self.db.insert_tab(&id, &s.id, window_id, &url)?;
        self.push_state().await;
        Ok(tab)
    }

    fn forget_tab(&self, id: &str) {
        let Some(t) = self.tabs.write().remove(id) else { return };
        self.stop_cast(id);
        let _ = self.db.close_tab(id);
        if let Some(s) = self.session(&t.session_id) {
            s.tabs.write().retain(|x| x != id);
            let mut cur = s.current.write();
            if cur.as_deref() == Some(id) {
                *cur = s.tabs.read().last().cloned();
            }
        }
        let me = self.me();
        tokio::spawn(async move { me.push_state().await });
    }

    pub async fn close_tab(&self, id: &str) -> Result<()> {
        let t = self.tab(id).ok_or_else(|| anyhow!("no tab {id}"))?;
        let _ = t.page.clone().close().await;
        self.forget_tab(id);
        Ok(())
    }

    pub async fn select_tab(&self, id: &str) -> Result<Arc<Tab>> {
        let t = self.tab(id).ok_or_else(|| anyhow!("no tab {id}"))?;
        if let Some(s) = self.session(&t.session_id) {
            *s.current.write() = Some(id.into());
            *self.current_session.write() = Some(s.id.clone());
        }
        let _ = t.page.bring_to_front().await;
        self.push_state().await;
        Ok(t)
    }

    /// Current tab of a session; opens one if the session has none.
    pub async fn ensure_tab(&self, s: &Arc<Session>) -> Result<Arc<Tab>> {
        let cur = s.current.read().clone();
        if let Some(id) = cur
            && let Some(t) = self.tab(&id)
        {
            return Ok(t);
        }
        if let Some(id) = s.tabs.read().last().cloned()
            && let Some(t) = self.tab(&id)
        {
            *s.current.write() = Some(id);
            return Ok(t);
        }
        self.new_tab(s, "about:blank", false).await
    }

    // ---------------------------------------------------------------- state

    pub async fn state(&self) -> Value {
        let mut infos: HashMap<String, (String, String)> = HashMap::new();
        let insts: Vec<_> = self.instances.lock().await.values().cloned().collect();
        for i in insts {
            if let Ok(r) = i.browser.execute(GetTargetsParams::default()).await {
                for t in &r.result.target_infos {
                    infos.insert(t.target_id.as_ref().to_string(), (t.url.clone(), t.title.clone()));
                }
            }
        }
        let sessions: Vec<Value> = self
            .sessions()
            .iter()
            .map(|s| {
                let tabs: Vec<Value> = s
                    .tabs
                    .read()
                    .iter()
                    .filter_map(|id| self.tab(id))
                    .map(|t| {
                        let (url, title) = infos.get(&t.id).cloned().unwrap_or_default();
                        json!({ "id": t.id, "url": url, "title": title, "window": t.window_id })
                    })
                    .collect();
                json!({
                    "id": s.id, "profile": s.profile, "incognito": s.incognito, "label": s.label,
                    "human": s.control.is_human(), "current_tab": *s.current.read(), "tabs": tabs,
                })
            })
            .collect();
        json!({
            "t": "state",
            "current_session": self.current_session_id(),
            "sessions": sessions,
            "profiles": self.db.profiles().unwrap_or_default(),
        })
    }

    pub async fn push_state(&self) {
        let st = self.state().await;
        let s = st.to_string();
        {
            let mut last = self.last_state.lock();
            if *last == s {
                return;
            }
            *last = s;
        }
        // persist url/title for restore
        if let Some(arr) = st["sessions"].as_array() {
            for sess in arr {
                for t in sess["tabs"].as_array().into_iter().flatten() {
                    let _ = self.db.update_tab(
                        t["id"].as_str().unwrap_or(""),
                        t["url"].as_str().unwrap_or(""),
                        t["title"].as_str().unwrap_or(""),
                    );
                }
            }
        }
        self.bus.emit(st);
    }

    /// Background: state refresh + idle release of human control.
    pub fn spawn_tickers(&self) {
        let me = self.me.clone();
        tokio::spawn(async move {
            let mut n = 0u64;
            loop {
                tokio::time::sleep(Duration::from_millis(300)).await;
                let Some(m) = me.upgrade() else { break };
                for s in m.sessions() {
                    if s.control.is_human() {
                        m.release_if_idle(&s, false).await;
                    }
                }
                n += 1;
                if n % 4 == 0 {
                    m.push_state().await;
                }
            }
        });
    }

    pub async fn release_if_idle(&self, s: &Arc<Session>, force: bool) {
        let url = match s.current.read().clone().and_then(|id| self.tab(&id)) {
            Some(t) => Some(t),
            None => None,
        };
        let url = match url {
            Some(t) => t.page.url().await.ok().flatten(),
            None => None,
        };
        if let Some((tid, summary)) = s.control.maybe_release(self.cfg.idle_release(), force, url) {
            if let Some(id) = tid {
                let _ = self.db.takeover_end(id, &summary);
            }
            self.log_system(&s.id, "handback", json!({ "summary": summary }));
            self.bus.emit(json!({ "t": "control", "session": s.id, "who": "agent", "summary": summary }));
            self.push_state().await;
        }
    }

    /// Human input arrived for a tab: flip control instantly.
    pub fn human_touch(&self, s: &Arc<Session>, t: Touch) {
        if s.control.touch(t) {
            if let Ok(id) = self.db.takeover_start(&s.id) {
                s.control.set_takeover_id(id);
            }
            self.log_system(&s.id, "takeover", json!({}));
            self.bus.emit(json!({ "t": "control", "session": s.id, "who": "human" }));
            let me = self.me();
            tokio::spawn(async move { me.push_state().await });
        }
    }

    pub fn log_system(&self, session: &str, tool: &str, args: Value) {
        let actor = if matches!(tool, "takeover" | "handback") { "human" } else { "system" };
        self.log(session, None, actor, tool, args, "", true, 0, None);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn log(
        &self,
        session: &str,
        tab: Option<&str>,
        actor: &str,
        tool: &str,
        args: Value,
        summary: &str,
        ok: bool,
        ms: i64,
        point: Option<(f64, f64)>,
    ) {
        let mut args = args;
        if let Some(o) = args.as_object_mut() {
            o.retain(|_, v| !v.is_null());
        }
        let ts = now_ms();
        let id = self.db.log_action(ts, Some(session), tab, actor, tool, &args, summary, ok, ms).unwrap_or(0);
        self.bus.emit(json!({
            "t": "action", "phase": "end", "id": id, "ts": ts, "session": session, "tab": tab,
            "actor": actor, "tool": tool, "args": args, "summary": summary, "ok": ok, "ms": ms,
            "point": point.map(|(x, y)| json!({ "x": x, "y": y })),
        }));
    }

    // ---------------------------------------------------------------- screencast

    pub async fn watch(&self, tab_id: &str) -> Result<()> {
        let tab = self.tab(tab_id).ok_or_else(|| anyhow!("no tab {tab_id}"))?;
        {
            let mut casts = self.casts.lock();
            if let Some(c) = casts.get_mut(tab_id) {
                c.viewers += 1;
                return Ok(());
            }
        }
        let _ = tab.page.bring_to_front().await;
        let mut frames = tab.page.event_listener::<EventScreencastFrame>().await?;
        let params = StartScreencastParams::builder()
            .format(StartScreencastFormat::Jpeg)
            .quality(self.cfg.jpeg_quality())
            .max_width(2000)
            .max_height(2000)
            .every_nth_frame(1)
            .build();
        tab.page.execute(params).await?;
        let bus = self.bus.clone();
        let page = tab.page.clone();
        let tlog = tab.log.clone();
        let tid = tab_id.to_string();
        let task = tokio::spawn(async move {
            let mut last_edit = Instant::now() - Duration::from_secs(5);
            let b64 = base64::engine::general_purpose::STANDARD;
            while let Some(ev) = frames.next().await {
                let _ = page.execute(ScreencastFrameAckParams::new(ev.session_id)).await;
                let data: &str = ev.data.as_ref();
                let Ok(jpeg) = b64.decode(data) else { continue };
                let m = &ev.metadata;
                let meta = json!({
                    "w": m.device_width, "h": m.device_height, "top": m.offset_top,
                    "scale": m.page_scale_factor, "sx": m.scroll_offset_x, "sy": m.scroll_offset_y,
                });
                let _ = bus.frames.send(Frame { tab: tid.clone(), jpeg: Arc::new(jpeg), meta });
                if last_edit.elapsed() > Duration::from_millis(250) && tlog.dialog().is_none() {
                    last_edit = Instant::now();
                    if let Ok(Ok(r)) = tokio::time::timeout(Duration::from_millis(400), page.evaluate(js::EDITABLES)).await
                        && let Some(v) = r.value()
                    {
                        bus.emit(json!({ "t": "editables", "tab": tid, "map": v }));
                    }
                }
            }
        });
        self.casts.lock().insert(tab_id.to_string(), Cast { viewers: 1, task });
        Ok(())
    }

    pub async fn unwatch(&self, tab_id: &str) {
        let stop = {
            let mut casts = self.casts.lock();
            match casts.get_mut(tab_id) {
                Some(c) if c.viewers > 1 => {
                    c.viewers -= 1;
                    false
                }
                Some(_) => true,
                None => false,
            }
        };
        if stop {
            self.stop_cast(tab_id);
            if let Some(t) = self.tab(tab_id) {
                let _ = t.page.execute(StopScreencastParams::default()).await;
            }
        }
    }

    fn stop_cast(&self, tab_id: &str) {
        if let Some(c) = self.casts.lock().remove(tab_id) {
            c.task.abort();
        }
    }

    /// Restart a tab's screencast (e.g. after a cross-process navigation stalls it).
    pub async fn kick_cast(&self, tab_id: &str) {
        let viewers = self.casts.lock().get(tab_id).map(|c| c.viewers);
        if let Some(v) = viewers {
            self.stop_cast(tab_id);
            if self.watch(tab_id).await.is_ok()
                && let Some(c) = self.casts.lock().get_mut(tab_id)
            {
                c.viewers = v;
            }
        }
    }

    // ---------------------------------------------------------------- downloads

    pub fn downloads_dir(&self) -> PathBuf {
        self.cfg.data_dir.join("downloads")
    }

    async fn setup_downloads(&self, inst: &Arc<Instance>, ctx: Option<BrowserContextId>) {
        if inst.external {
            return;
        }
        use chromiumoxide::cdp::browser_protocol::browser::{SetDownloadBehaviorBehavior, SetDownloadBehaviorParams};
        let dir = self.downloads_dir();
        let _ = std::fs::create_dir_all(&dir);
        let mut p = SetDownloadBehaviorParams::new(SetDownloadBehaviorBehavior::Allow);
        p.download_path = Some(dir.to_string_lossy().to_string());
        p.events_enabled = Some(true);
        p.browser_context_id = ctx.clone();
        if let Err(e) = inst.browser.execute(p).await {
            tracing::warn!("download behavior: {e}");
        }
        if ctx.is_some() {
            return; // listeners are per browser, already attached
        }
        use chromiumoxide::cdp::browser_protocol::browser::{EventDownloadProgress, EventDownloadWillBegin};
        if let Ok(mut s) = inst.browser.event_listener::<EventDownloadWillBegin>().await {
            let me = self.me.clone();
            tokio::spawn(async move {
                while let Some(e) = s.next().await {
                    let Some(m) = me.upgrade() else { break };
                    let v = json!({ "guid": e.guid, "url": e.url, "file": e.suggested_filename, "state": "inProgress", "received": 0, "total": 0, "ts": now_ms() });
                    {
                        let mut d = m.downloads.lock();
                        if d.len() > 200 { d.remove(0); }
                        d.push(v.clone());
                    }
                    m.bus.emit(json!({ "t": "download", "d": v }));
                }
            });
        }
        if let Ok(mut s) = inst.browser.event_listener::<EventDownloadProgress>().await {
            let me = self.me.clone();
            tokio::spawn(async move {
                while let Some(e) = s.next().await {
                    let Some(m) = me.upgrade() else { break };
                    let state = e.state.as_ref().to_string();
                    let mut emit = None;
                    if let Some(d) = m.downloads.lock().iter_mut().find(|d| d["guid"] == e.guid.as_str()) {
                        d["received"] = json!(e.received_bytes as i64);
                        d["total"] = json!(e.total_bytes as i64);
                        if d["state"] != state.as_str() {
                            d["state"] = json!(state);
                            if let Some(fp) = &e.file_path { d["path"] = json!(fp); }
                            emit = Some(d.clone());
                        }
                    }
                    if let Some(d) = emit { m.bus.emit(json!({ "t": "download", "d": d })); }
                }
            });
        }
    }

    pub fn downloads(&self) -> Vec<Value> {
        self.downloads.lock().clone()
    }

    pub async fn instance_for(&self, s: &Session) -> Arc<Instance> {
        s.instance.clone()
    }

    pub async fn restart_profile_if_running(&self, profile: &str) -> Result<()> {
        if self.connected() {
            bail!("not available in connect mode: the external browser is not launched by this server");
        }
        if self.instances.lock().await.contains_key(profile) {
            self.restart_profile(profile).await?;
        }
        Ok(())
    }

    pub async fn any_instance(&self) -> Option<Arc<Instance>> {
        self.instances.lock().await.values().next().cloned()
    }

    /// Restart a profile's Chrome so new launch flags (extensions) apply. Sessions are re-opened.
    pub async fn restart_profile(&self, profile: &str) -> Result<()> {
        let sess: Vec<_> = self.sessions().into_iter().filter(|s| s.profile == profile && !s.incognito).collect();
        let mut keep = vec![];
        for s in &sess {
            let st = self.state().await;
            let urls: Vec<String> = st["sessions"].as_array().into_iter().flatten()
                .filter(|x| x["id"] == s.id.as_str())
                .flat_map(|x| x["tabs"].as_array().cloned().unwrap_or_default())
                .filter_map(|t| t["url"].as_str().map(String::from)).collect();
            keep.push((s.id.clone(), s.label.clone(), urls));
            // drop session objects without marking them closed in the db
            self.sessions.write().remove(&s.id);
            self.order.write().retain(|x| x != &s.id);
            for t in s.tabs.read().iter() { self.tabs.write().remove(t); self.stop_cast(t); }
        }
        if let Some(i) = self.instances.lock().await.remove(profile) {
            let _ = i.browser.execute(CloseParams::default()).await;
        }
        // wait for Chrome to release the profile lock
        let lock = self.cfg.data_dir.join(if self.cfg.native() { "native-profiles" } else { "profiles" }).join(profile).join("SingletonLock");
        for _ in 0..40 {
            if std::fs::symlink_metadata(&lock).is_err() { break; }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        for (id, label, urls) in keep {
            self.create_session(Some(profile.to_string()), false, label, Some(id), urls).await?;
        }
        if sess.is_empty() {
            self.push_state().await;
        }
        Ok(())
    }

    // ---------------------------------------------------------------- profiles

    pub async fn delete_profile(&self, name: &str) -> Result<()> {
        if self.connected() {
            bail!("not available in connect mode");
        }
        validate_profile(name)?;
        if self.sessions().iter().any(|s| s.profile == name && !s.incognito) {
            bail!("profile `{name}` has open sessions; close them first");
        }
        if let Some(i) = self.instances.lock().await.remove(name) {
            let _ = i.browser.execute(CloseParams::default()).await;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
        let dir = self.cfg.data_dir.join("profiles").join(name);
        if dir.exists() {
            std::fs::remove_dir_all(&dir)?;
        }
        self.db.delete_profile(name)?;
        self.push_state().await;
        Ok(())
    }

    pub async fn shutdown(&self) {
        let insts: Vec<_> = self.instances.lock().await.drain().map(|(_, v)| v).collect();
        for i in insts {
            if i.external {
                continue; // just disconnect
            }
            let _ = tokio::time::timeout(Duration::from_secs(5), i.browser.execute(CloseParams::default())).await;
            if let Some(d) = &i.tmp_dir {
                tokio::time::sleep(Duration::from_millis(300)).await;
                let _ = std::fs::remove_dir_all(d);
            }
            tracing::info!("closed Chrome `{}`", i.key);
        }
        crate::native::shutdown_display();
    }
}

pub fn validate_profile(name: &str) -> Result<()> {
    if name.is_empty() || name.len() > 64 || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        bail!("profile name must be 1-64 chars of [A-Za-z0-9_-]");
    }
    if name.starts_with("__") {
        bail!("profile names starting with __ are reserved");
    }
    Ok(())
}

/// A previous run that was killed hard leaves Chrome's SingletonLock (and sometimes an orphaned
/// Chrome) behind. Remove the lock if its owner is gone; kill the orphan if it is ours.
fn clear_stale_lock(udd: &std::path::Path) -> Result<()> {
    #[cfg(unix)]
    {
        let lock = udd.join("SingletonLock");
        let Ok(target) = std::fs::read_link(&lock) else { return Ok(()) };
        let t = target.to_string_lossy().to_string();
        let pid: Option<i32> = t.rsplit('-').next().and_then(|p| p.parse().ok());
        if let Some(pid) = pid {
            // `ps` works on Linux and macOS
            let cmd = std::process::Command::new("ps")
                .args(["-p", &pid.to_string(), "-o", "command="])
                .output()
                .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
                .unwrap_or_default();
            if cmd.contains(&*udd.to_string_lossy()) {
                let ppid: i32 = std::process::Command::new("ps")
                    .args(["-p", &pid.to_string(), "-o", "ppid="])
                    .output()
                    .ok()
                    .and_then(|o| String::from_utf8_lossy(&o.stdout).trim().parse().ok())
                    .unwrap_or(1);
                let parent = std::process::Command::new("ps")
                    .args(["-p", &ppid.to_string(), "-o", "command="])
                    .output()
                    .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
                    .unwrap_or_default();
                if ppid > 1 && parent.contains("browser-use-mcp") {
                    // a live server owns this profile: leave it alone
                    return Err(anyhow!(
                        "profile `{}` is in use by another running browser-use-mcp (pid {ppid}). \
                         Use session_create with another profile or incognito:true, or point this agent at the \
                         running server's /mcp URL instead of starting a second one",
                        udd.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()
                    ));
                }
                tracing::warn!("killing orphaned Chrome (pid {pid}) holding {}", udd.display());
                let _ = std::process::Command::new("kill").args(["-9", &pid.to_string()]).status();
                std::thread::sleep(Duration::from_millis(400));
            }
            // otherwise the owner is gone (or the pid was reused): the lock is stale
        }
        for f in ["SingletonLock", "SingletonSocket", "SingletonCookie"] {
            let _ = std::fs::remove_file(udd.join(f));
        }
    }
    #[cfg(windows)]
    {
        let _ = std::fs::remove_file(udd.join("lockfile"));
    }
    Ok(())
}

/// Tiny built-in no-op extension: keeps Chrome's extension system on (so chrome://extensions,
/// developer mode and user extensions work) without relying on --disable-extensions defaults.
fn helper_extension(data_dir: &std::path::Path) -> Result<String> {
    let dir = data_dir.join("extensions").join("_browser_use_helper");
    let man = dir.join("manifest.json");
    if !man.exists() {
        std::fs::create_dir_all(&dir)?;
        std::fs::write(&man, r#"{"manifest_version":3,"name":"browser-use helper","version":"1.0","description":"Keeps the extension system enabled for browser-use-mcp."}"#)?;
    }
    Ok(dir.to_string_lossy().to_string())
}

/// Can this process create files in /dev/shm? (Chrome aborts at startup when it can't.)
pub fn dev_shm_writable() -> bool {
    #[cfg(target_os = "linux")]
    {
        let p = std::path::Path::new("/dev/shm").join(format!(".bum-probe-{}", std::process::id()));
        match std::fs::File::create(&p) {
            Ok(_) => {
                let _ = std::fs::remove_file(&p);
                true
            }
            Err(_) => false,
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        true
    }
}

impl Manager {
    /// Close every Chrome so changed launch settings apply; sessions are reopened with their tabs.
    pub async fn restart_all(&self) -> Result<()> {
        if self.connected() {
            return Ok(()); // never restart someone else's browser
        }
        let keys: Vec<String> = self.instances.lock().await.keys().cloned().collect();
        for k in keys {
            if k == INCOGNITO_KEY {
                continue; // ephemeral contexts can't be carried over
            }
            self.restart_profile(&k).await?;
        }
        Ok(())
    }
}

/// chromiumoxide renders every arg as `--{key}[={values}]`, so keys must be passed without the
/// leading dashes, and `key=value` as a pair (otherwise Chrome receives `----flag` and ignores it).
trait ChromeArgs: Sized {
    fn flags(self, list: &[&str]) -> Self;
}
impl ChromeArgs for chromiumoxide::browser::BrowserConfigBuilder {
    fn flags(self, list: &[&str]) -> Self {
        let keys: Vec<String> = list.iter().map(|s| s.trim_start_matches('-')).filter(|s| !s.contains('=')).map(String::from).collect();
        let pairs: Vec<(String, String)> = list
            .iter()
            .filter_map(|s| s.trim_start_matches('-').split_once('=').map(|(k, v)| (k.to_string(), v.to_string())))
            .collect();
        self.args(keys).args(pairs.iter().map(|(k, v)| (k.as_str(), v.as_str())))
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        if let Some(c) = &self.child
            && let Ok(mut c) = c.lock()
        {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}
