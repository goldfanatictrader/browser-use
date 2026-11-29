//! Built-in Cloudflare tunnel: runs the cloudflared binary embedded in this executable
//! (release builds) to expose the mirror + /mcp on a public HTTPS URL.
use crate::App;
use anyhow::{Result, anyhow};
use std::{path::PathBuf, process::Stdio, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::Command,
};

mod embedded {
    include!(concat!(env!("OUT_DIR"), "/embedded_cloudflared.rs"));
}

#[allow(dead_code)]
pub fn is_embedded() -> bool {
    embedded::CLOUDFLARED.is_some()
}

fn exe_name() -> &'static str {
    if cfg!(windows) { "cloudflared.exe" } else { "cloudflared" }
}

async fn resolve(data_dir: &std::path::Path) -> Result<PathBuf> {
    if let Some(bin) = embedded::CLOUDFLARED {
        let dir = data_dir.join("bin").join(embedded::CLOUDFLARED_ID);
        let p = dir.join(exe_name());
        if !p.exists() {
            std::fs::create_dir_all(&dir)?;
            let tmp = dir.join(format!("{}.tmp", exe_name()));
            std::fs::write(&tmp, bin)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755))?;
            }
            std::fs::rename(&tmp, &p)?;
        }
        return Ok(p);
    }
    // dev builds: cloudflared on PATH
    let path = std::env::var_os("PATH").unwrap_or_default();
    for d in std::env::split_paths(&path) {
        let p = d.join(exe_name());
        if p.is_file() {
            return Ok(p);
        }
    }
    Err(anyhow!("this build has no embedded cloudflared and none was found on PATH"))
}

/// Start (and keep restarting) the tunnel. `token` = named tunnel; None = quick tunnel.
pub async fn start(app: Arc<App>, port: u16, token: Option<String>, print: bool) -> Result<()> {
    let exe = resolve(&app.cfg.data_dir).await?;
    tokio::spawn(async move {
        let mut backoff = 1u64;
        loop {
            let mut cmd = Command::new(&exe);
            cmd.arg("tunnel").arg("--no-autoupdate");
            match &token {
                Some(t) => {
                    cmd.arg("run").arg("--token").arg(t);
                }
                None => {
                    cmd.arg("--url").arg(format!("http://127.0.0.1:{port}"));
                }
            }
            cmd.stdout(Stdio::null()).stderr(Stdio::piped()).stdin(Stdio::null()).kill_on_drop(true);
            let mut child = match cmd.spawn() {
                Ok(c) => c,
                Err(e) => {
                    tracing::error!("cloudflared failed to start: {e}");
                    return;
                }
            };
            tracing::info!("cloudflared started ({})", if token.is_some() { "named tunnel" } else { "quick tunnel" });
            if let Some(err) = child.stderr.take() {
                let mut lines = BufReader::new(err).lines();
                let app2 = app.clone();
                tokio::spawn(async move {
                    while let Ok(Some(l)) = lines.next_line().await {
                        tracing::debug!("cloudflared: {l}");
                        if let Some(i) = l.find("https://")
                            && let Some(url) = l[i..].split_whitespace().next()
                            && url.contains(".trycloudflare.com")
                        {
                            let url = url.trim_end_matches(['|', ' ']).to_string();
                            app2.set_public_base(&url);
                            tracing::info!("tunnel ready: {url}");
                            if print {
                                eprintln!(" Tunnel   : {}", app2.mirror_url());
                                eprintln!("            MCP {}", app2.mcp_url());
                            }
                        }
                        if l.contains("Registered tunnel connection") {
                            tracing::info!("tunnel connection registered");
                        }
                    }
                });
            }
            let st = child.wait().await;
            tracing::warn!("cloudflared exited ({st:?}); restarting in {backoff}s");
            tokio::time::sleep(Duration::from_secs(backoff)).await;
            backoff = (backoff * 2).min(30);
        }
    });
    Ok(())
}
