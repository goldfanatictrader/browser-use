//! Runtime server control used by the MCP tools (mirrors every CLI option).
use crate::{App, mcp::{AgentP, SettingsP}, setup, tunnel};
use anyhow::{Result, anyhow, bail};
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};

fn is_loopback_addr(addr: &str) -> bool {
    addr.starts_with("127.") || addr.starts_with("localhost") || addr.starts_with("[::1]")
}

impl App {
    pub async fn info(&self) -> Value {
        let s = self.cfg.settings();
        let (tun_url, tun_named, tun_err) = match &*self.tunnel.lock() {
            Some(t) => (t.url.read().clone(), Some(t.named), t.last_error.read().clone()),
            None => (None, None, None),
        };
        json!({
            "version": env!("CARGO_PKG_VERSION"),
            "mode": self.mode,
            "uptime_s": self.started.elapsed().as_secs(),
            "mirror": self.mirror_url(),
            "mcp": self.mcp_url(),
            "local": { "mirror": format!("{}/", self.local_base), "mcp": format!("{}/mcp", self.local_base) },
            "tunnel": {
                "active": tun_named.is_some(), "named": tun_named, "url": tun_url, "error": tun_err,
                "mirror": tun_url.as_ref().map(|_| self.mirror_url()), "mcp": tun_url.as_ref().map(|_| self.mcp_url()),
            },
            "listeners": self.listeners.lock().keys().cloned().collect::<Vec<_>>(),
            "token_set": s.token.is_some(),
            "backend": self.mgr.backend_name(),
            "chrome": {
                "built_in": crate::chrome::is_embedded(),
                "system_chrome": crate::native::system_chrome(),
                "override": s.chrome,
                "container_safe_mode": self.mgr.safe_mode(),
                "dev_shm_writable": crate::manager::dev_shm_writable(),
            },
            "data_dir": self.cfg.data_dir,
            "settings": {
                "headed": s.headed, "no_sandbox": s.no_sandbox, "window": format!("{}x{}", s.window.0, s.window.1),
                "idle_release_s": s.idle_release_s, "jpeg_quality": s.jpeg_quality, "public_url": s.public_url, "restore": s.restore,
                "native": s.native, "stealth": s.stealth, "connect": s.connect,
            },
            "sessions": self.mgr.sessions().len(),
        })
    }

    fn ensure_token(&self) -> String {
        if let Some(t) = self.cfg.token() {
            return t;
        }
        let t = crate::random_token();
        self.cfg.update(|s| s.token = Some(t.clone()));
        t
    }

    pub async fn tunnel_start(self: &Arc<Self>, named: Option<String>, wait_s: u64) -> Result<String> {
        if self.tunnel.lock().is_some() {
            let v = self.info().await;
            if v["tunnel"]["url"].is_string() {
                return Ok(self.links_text("Tunnel already running."));
            }
            self.tunnel.lock().take(); // stuck: restart it
        }
        self.ensure_token();
        let t = tunnel::start(self.clone(), self.port, named.clone(), false).await?;
        let (url, err) = (t.url.clone(), t.last_error.clone());
        *self.tunnel.lock() = Some(t);
        let deadline = std::time::Instant::now() + Duration::from_secs(wait_s.clamp(5, 120));
        while std::time::Instant::now() < deadline {
            if url.read().is_some() {
                return Ok(self.links_text("Tunnel is up."));
            }
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
        let e = err.read().clone().unwrap_or_else(|| "no response from Cloudflare".into());
        if named.is_some() {
            return Ok(format!(
                "Named tunnel started but not confirmed yet ({e}). It serves whatever hostname you routed to \
                 http://127.0.0.1:{} in Cloudflare Zero Trust; call server_set_public_url with that hostname so links use it.",
                self.port
            ));
        }
        Err(anyhow!(
            "tunnel did not come up within {wait_s}s: {e}. This environment may block outbound connections to Cloudflare \
             (region1.v2.argotunnel.com:7844 / trycloudflare.com). Still retrying in the background; check tunnel_status."
        ))
    }

    pub fn tunnel_stop(&self) -> Result<String> {
        let t = self.tunnel.lock().take().ok_or_else(|| anyhow!("no tunnel running"))?;
        drop(t);
        let base = self.cfg.settings().public_url.unwrap_or_else(|| self.local_base.clone());
        self.set_public_base(&base);
        Ok("tunnel closed".into())
    }

    fn links_text(&self, head: &str) -> String {
        format!(
            "{head}\n\nMirror (watch & take over — open on any device): {}\nMCP URL (for other agents): {}\n\n\
             ChatGPT: Settings → Apps → Advanced → Developer mode → Create app → paste the MCP URL, Authentication: none.\n\
             claude.ai: Settings → Connectors → Add custom connector → paste the MCP URL.\n\
             Anyone with these links can control this browser; call server_set_token to rotate.",
            self.mirror_url(),
            self.mcp_url()
        )
    }

    pub async fn apply_settings(&self, p: SettingsP) -> Result<String> {
        let mut changed = vec![];
        let mut browser = false;
        let win = match &p.window {
            Some(w) => Some(
                w.split_once('x')
                    .and_then(|(a, b)| Some((a.trim().parse::<u32>().ok()?, b.trim().parse::<u32>().ok()?)))
                    .ok_or_else(|| anyhow!("window must look like 1280x800"))?,
            ),
            None => None,
        };
        let chrome = match &p.chrome_path {
            Some(c) if c.trim().is_empty() => Some(None),
            Some(c) => {
                let pb = std::path::PathBuf::from(c);
                if !pb.exists() {
                    bail!("chrome_path does not exist: {c}");
                }
                Some(Some(pb))
            }
            None => None,
        };
        self.cfg.update(|s| {
            if let Some(v) = p.headed { s.headed = v; changed.push(format!("headed={v}")); browser = true; }
            if let Some(v) = p.no_sandbox { s.no_sandbox = v; changed.push(format!("no_sandbox={v}")); browser = true; }
            if let Some(v) = win { s.window = v; changed.push(format!("window={}x{}", v.0, v.1)); browser = true; }
            if let Some(v) = p.idle_release { s.idle_release_s = v.max(0.5); changed.push(format!("idle_release={v}s")); }
            if let Some(v) = p.jpeg_quality { s.jpeg_quality = v.clamp(1, 100); changed.push(format!("jpeg_quality={v}")); }
            if let Some(v) = chrome.clone() { changed.push(format!("chrome={}", v.as_ref().map(|p| p.display().to_string()).unwrap_or("built-in".into()))); s.chrome = v; browser = true; }
            if let Some(v) = p.restore { s.restore = v; changed.push(format!("restore={v}")); }
            if let Some(v) = p.native { s.native = v; changed.push(format!("native={v}")); browser = true; }
            if let Some(v) = p.stealth { s.stealth = v; changed.push(format!("stealth={v}")); browser = true; }
            if let Some(v) = &p.connect {
                let v = v.trim().to_string();
                changed.push(if v.is_empty() { "connect=off".into() } else { format!("connect={v}") });
                s.connect = (!v.is_empty()).then_some(v);
                browser = true;
            }
        });
        if changed.is_empty() {
            return Ok("nothing to change; current settings:\n".to_string() + &serde_json::to_string_pretty(&self.info().await["settings"])?);
        }
        if p.persist.unwrap_or(true) {
            self.cfg.persist()?;
        }
        let mut out = format!("updated: {}", changed.join(", "));
        if browser {
            if p.native.is_some() || p.connect.is_some() {
                // backend switched: drop every browser/session of the old backend (an external browser is only detached)
                self.mgr.switch_backend().await;
                let _ = self.mgr.ensure_session().await?;
                out.push_str(&format!(" — now using {}", self.mgr.backend_name()));
            } else if p.restart_browsers.unwrap_or(true) {
                self.mgr.restart_all().await?;
                out.push_str(" — Chrome restarted, sessions and tabs reopened (incognito sessions keep the old settings until closed)");
            } else {
                out.push_str(" — applies to the next Chrome launch");
            }
        }
        Ok(out)
    }

    pub fn set_token(&self, token: Option<String>, clear: bool) -> Result<String> {
        if clear {
            if self.tunnel.lock().is_some() || self.mode == "remote HTTP" || self.listeners.lock().keys().any(|a| !is_loopback_addr(a)) {
                bail!("refusing to clear the token while the server is reachable from outside (tunnel/remote listener)");
            }
            self.cfg.update(|s| s.token = None);
            return Ok("token cleared; only local (127.0.0.1) access is allowed".into());
        }
        let t = token.filter(|t| t.len() >= 8).unwrap_or_else(crate::random_token);
        self.cfg.update(|s| s.token = Some(t));
        Ok(format!("token set.\nmirror: {}\nmcp: {}\nUpdate any connected remote agents with the new URL/token.", self.mirror_url(), self.mcp_url()))
    }

    pub async fn listen(&self, addr: &str) -> Result<String> {
        if self.listeners.lock().contains_key(addr) {
            return Ok(format!("already listening on {addr}"));
        }
        if !is_loopback_addr(addr) {
            self.ensure_token();
        }
        let router = self.router.get().cloned().ok_or_else(|| anyhow!("server not ready"))?;
        let l = tokio::net::TcpListener::bind(addr).await.map_err(|e| anyhow!("bind {addr}: {e}"))?;
        let local = l.local_addr()?;
        let h = tokio::spawn(async move {
            let _ = axum::serve(l, router.into_make_service()).await;
        });
        self.listeners.lock().insert(addr.to_string(), h);
        let host = if local.ip().is_unspecified() { crate::lan_ip().unwrap_or_else(|| "127.0.0.1".into()) } else { local.ip().to_string() };
        let tok = self.cfg.token().map(|t| format!("?token={t}")).unwrap_or_default();
        Ok(format!(
            "listening on {local}\nmirror: http://{host}:{}/{tok}\nmcp: http://{host}:{}/mcp{tok}\n(plain HTTP — use tunnel_start or a reverse proxy for HTTPS)",
            local.port(),
            local.port()
        ))
    }

    pub fn agent_setup(&self, p: AgentP, write: bool) -> Result<String> {
        let exe = std::env::current_exe()?;
        let exe = crate::chrome::canon(&exe).unwrap_or(exe).to_string_lossy().to_string();
        let remote_only = matches!(p.agent.as_str(), "chatgpt" | "claude-web");
        let public = !self.base().starts_with(&self.local_base);
        let (url, token) = match (&p.url, remote_only && public) {
            (Some(u), _) => (Some(u.clone()), p.token.clone()),
            (None, true) => (Some(format!("{}/mcp", self.base())), self.cfg.token()),
            (None, false) => (None, p.token.clone()),
        };
        let t = setup::Target { name: p.name.unwrap_or_else(|| "browser".into()), url, token, exe, args: p.server_args.unwrap_or_default() };
        let agents: Vec<&str> = if p.agent == "all" {
            setup::CLIENTS.iter().map(|(k, _)| *k).filter(|k| !matches!(*k, "chatgpt" | "claude-web") && setup::detected(k)).collect()
        } else if setup::CLIENTS.iter().any(|(k, _)| *k == p.agent) {
            vec![p.agent.as_str()]
        } else {
            bail!("unknown agent `{}`\n\n{}", p.agent, setup::list());
        };
        let mut out = vec![];
        for a in agents {
            let r = if write { setup::install(a, &t) } else { setup::snippet(a, &t) };
            out.push(match r {
                Ok(s) => s,
                Err(e) if remote_only => format!("✗ {a}: {e:#}\nTip: call tunnel_start first, then ask again."),
                Err(e) => format!("✗ {a}: {e:#}"),
            });
        }
        Ok(out.join("\n\n"))
    }
}
