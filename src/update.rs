//! Self-update from GitHub Releases: same target triple and variant (full/lite), SHA256-verified,
//! safe replacement of the running executable (also on Windows).
use anyhow::{Context, Result, anyhow, bail};
use sha2::{Digest, Sha256};
use std::{io::Read, path::Path};

const REPO: &str = "goldfanatictrader/browser-use";

pub fn target() -> &'static str {
    env!("BUM_TARGET")
}
fn variant_suffix() -> &'static str {
    if crate::chrome::is_embedded() { "" } else { "-lite" }
}
fn ext() -> &'static str {
    if cfg!(windows) { "zip" } else { "tar.gz" }
}

fn newer(latest: &str, current: &str) -> bool {
    let p = |v: &str| v.trim_start_matches('v').split(['.', '-']).take(3).map(|x| x.parse::<u64>().unwrap_or(0)).collect::<Vec<_>>();
    p(latest) > p(current)
}

fn client() -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder().user_agent(concat!("browser-use-mcp/", env!("CARGO_PKG_VERSION"))).build()?)
}

pub struct Check {
    pub current: String,
    pub latest: String,
    pub available: bool,
    pub asset: String,
}

pub async fn check() -> Result<Check> {
    let v: serde_json::Value = serde_json::from_str(
        &client()?
            .get(format!("https://api.github.com/repos/{REPO}/releases/latest"))
            .header("Accept", "application/vnd.github+json")
            .send()
            .await?
            .error_for_status()
            .context("query GitHub releases")?
            .text()
            .await?,
    )?;
    let tag = v["tag_name"].as_str().ok_or_else(|| anyhow!("no release found"))?.to_string();
    let current = format!("v{}", env!("CARGO_PKG_VERSION"));
    Ok(Check {
        available: newer(&tag, &current),
        asset: format!("browser-use-mcp-{tag}-{}{}.{}", target(), variant_suffix(), ext()),
        current,
        latest: tag,
    })
}

/// Download, verify and install the latest release over the current executable.
pub async fn update(force: bool) -> Result<String> {
    let c = check().await?;
    if !c.available && !force {
        return Ok(format!("already up to date ({})", c.current));
    }
    let base = format!("https://github.com/{REPO}/releases/download/{}", c.latest);
    let http = client()?;
    let sums = http.get(format!("{base}/SHA256SUMS.txt")).send().await?.error_for_status()?.text().await?;
    let want = sums
        .lines()
        .find_map(|l| l.split_once("  ").filter(|(_, n)| n.trim() == c.asset).map(|(h, _)| h.trim().to_lowercase()))
        .ok_or_else(|| anyhow!("{} is not listed in SHA256SUMS.txt", c.asset))?;
    let data = http
        .get(format!("{base}/{}", c.asset))
        .send()
        .await?
        .error_for_status()
        .with_context(|| format!("download {}", c.asset))?
        .bytes()
        .await?;
    let got = hex::encode(Sha256::digest(&data));
    if got != want {
        bail!("checksum mismatch for {} (expected {want}, got {got})", c.asset);
    }
    let bin_name = if cfg!(windows) { "browser-use-mcp.exe" } else { "browser-use-mcp" };
    let new_bin = tokio::task::spawn_blocking(move || extract_binary(&data, bin_name)).await??;
    let exe = std::env::current_exe()?;
    replace_exe(&exe, &new_bin)?;
    Ok(format!(
        "updated {} → {} ({}). Restart the server (or reconnect the agent) to use it.",
        c.current,
        c.latest,
        exe.display()
    ))
}

fn extract_binary(data: &[u8], name: &str) -> Result<Vec<u8>> {
    if cfg!(windows) {
        let mut z = zip::ZipArchive::new(std::io::Cursor::new(data))?;
        for i in 0..z.len() {
            let mut f = z.by_index(i)?;
            if f.name().ends_with(&format!("/{name}")) || f.name() == name {
                let mut v = Vec::new();
                f.read_to_end(&mut v)?;
                return Ok(v);
            }
        }
    } else {
        let mut ar = tar::Archive::new(flate2::read::GzDecoder::new(data));
        for e in ar.entries()? {
            let mut e = e?;
            let p = e.path()?.to_path_buf();
            if p.file_name().map(|n| n == name).unwrap_or(false) {
                let mut v = Vec::new();
                e.read_to_end(&mut v)?;
                return Ok(v);
            }
        }
    }
    bail!("{name} not found in the release archive")
}

fn replace_exe(exe: &Path, bytes: &[u8]) -> Result<()> {
    let dir = exe.parent().ok_or_else(|| anyhow!("no parent dir"))?;
    let tmp = dir.join(format!(".browser-use-mcp.new-{}", std::process::id()));
    std::fs::write(&tmp, bytes).with_context(|| format!("write {} (is the folder writable?)", tmp.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755))?;
        // the running process keeps its inode; the path now points to the new binary
        std::fs::rename(&tmp, exe)?;
    }
    #[cfg(windows)]
    {
        // a running .exe can be renamed but not overwritten
        let old = exe.with_extension("exe.old");
        let _ = std::fs::remove_file(&old);
        std::fs::rename(exe, &old)?;
        if let Err(e) = std::fs::rename(&tmp, exe) {
            let _ = std::fs::rename(&old, exe);
            return Err(e.into());
        }
    }
    Ok(())
}

/// Leftover from a Windows update.
pub fn cleanup_old() {
    if let Ok(exe) = std::env::current_exe() {
        let _ = std::fs::remove_file(exe.with_extension("exe.old"));
    }
}
