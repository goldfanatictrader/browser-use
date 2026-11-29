//! Built-in Chrome: extract the Chrome embedded in this binary (release builds),
//! or download Chrome for Testing into the data dir (dev builds without an embed).
use anyhow::{Context, Result, anyhow, bail};
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
};

mod embedded {
    include!(concat!(env!("OUT_DIR"), "/embedded_chrome.rs"));
}

pub fn is_embedded() -> bool {
    embedded::CHROME_ZIP.is_some()
}

/// Resolve the Chrome executable this server will drive.
pub async fn resolve(data_dir: &Path, override_path: Option<PathBuf>) -> Result<PathBuf> {
    if let Some(p) = override_path {
        if p.exists() {
            return Ok(p);
        }
        bail!("--chrome path does not exist: {}", p.display());
    }

    let root = data_dir.join("chrome");
    if let Some(zip) = embedded::CHROME_ZIP {
        let dir = root.join(sanitize(embedded::CHROME_ID));
        let marker = dir.join(".bum-ok");
        if !marker.exists() {
            tracing::info!("extracting built-in Chrome ({}) to {}", embedded::CHROME_ID, dir.display());
            let d = dir.clone();
            tokio::task::spawn_blocking(move || extract_zip(zip, &d)).await??;
            fs::write(&marker, embedded::CHROME_ID)?;
            // drop Chrome builds left by older versions of this binary
            if let Ok(rd) = fs::read_dir(&root) {
                for e in rd.flatten() {
                    if e.path() != dir && e.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                        let _ = fs::remove_dir_all(e.path());
                    }
                }
            }
        }
        return find_exe(&dir, embedded::CHROME_EXE);
    }

    // No embedded Chrome (dev build): download Chrome for Testing once.
    let platform = cft_platform().ok_or_else(|| {
        anyhow!(
            "this build has no embedded Chrome and Chrome for Testing has no build for this \
             platform; use a release binary or pass --chrome <path>"
        )
    })?;
    let dir = root.join(format!("cft-{platform}"));
    let marker = dir.join(".bum-ok");
    if !marker.exists() {
        tracing::info!("downloading Chrome for Testing ({platform}) — first run only");
        let meta: serde_json::Value = serde_json::from_str(
            &http()?
                .get("https://googlechromelabs.github.io/chrome-for-testing/last-known-good-versions-with-downloads.json")
                .send()
                .await?
                .error_for_status()?
                .text()
                .await?,
        )?;
        let url = meta["channels"]["Stable"]["downloads"]["chrome"]
            .as_array()
            .and_then(|a| a.iter().find(|d| d["platform"] == platform))
            .and_then(|d| d["url"].as_str())
            .ok_or_else(|| anyhow!("no Chrome for Testing download for {platform}"))?
            .to_string();
        let bytes = http()?.get(&url).send().await?.error_for_status()?.bytes().await?;
        let d = dir.clone();
        tokio::task::spawn_blocking(move || extract_zip(&bytes, &d)).await??;
        fs::write(&marker, &url)?;
    }
    find_exe(&dir, "")
}

fn http() -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder().user_agent("browser-use-mcp").build()?)
}

fn sanitize(s: &str) -> String {
    s.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '.' { c } else { '_' }).collect()
}

pub fn cft_platform() -> Option<&'static str> {
    if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        Some("linux64")
    } else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        Some("mac-arm64")
    } else if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
        Some("mac-x64")
    } else if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
        Some("win64")
    } else if cfg!(all(target_os = "windows", target_arch = "x86")) {
        Some("win32")
    } else {
        None
    }
}

pub fn extract_zip(data: &[u8], dest: &Path) -> Result<()> {
    if dest.exists() {
        fs::remove_dir_all(dest).ok();
    }
    fs::create_dir_all(dest)?;
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(data)).context("open chrome zip")?;
    for i in 0..zip.len() {
        let mut f = zip.by_index(i)?;
        let Some(rel) = f.enclosed_name() else { continue };
        let out = dest.join(rel);
        let mode = f.unix_mode();
        if f.is_dir() {
            fs::create_dir_all(&out)?;
            continue;
        }
        if let Some(p) = out.parent() {
            fs::create_dir_all(p)?;
        }
        let is_link = mode.map(|m| m & 0o170000 == 0o120000).unwrap_or(false);
        if is_link {
            let mut target = String::new();
            f.read_to_string(&mut target)?;
            #[cfg(unix)]
            {
                let _ = fs::remove_file(&out);
                std::os::unix::fs::symlink(&target, &out)?;
            }
            #[cfg(not(unix))]
            {
                let _ = target;
            }
            continue;
        }
        let mut w = fs::File::create(&out)?;
        std::io::copy(&mut f, &mut w)?;
        #[cfg(unix)]
        if let Some(m) = mode {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&out, fs::Permissions::from_mode(m & 0o7777))?;
        }
    }
    Ok(())
}

fn find_exe(dir: &Path, hint: &str) -> Result<PathBuf> {
    if !hint.is_empty() {
        let p = dir.join(hint);
        if p.exists() {
            return Ok(p);
        }
    }
    let names: &[&str] = if cfg!(windows) {
        &["chrome.exe"]
    } else if cfg!(target_os = "macos") {
        &["Google Chrome for Testing", "Chromium", "Google Chrome"]
    } else {
        &["chrome", "chromium", "headless_shell"]
    };
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in fs::read_dir(&d)?.flatten() {
            let p = e.path();
            let ft = e.file_type()?;
            if ft.is_dir() {
                stack.push(p);
            } else if ft.is_file() {
                let n = e.file_name().to_string_lossy().to_string();
                let in_macos = !cfg!(target_os = "macos") || p.parent().map(|x| x.ends_with("Contents/MacOS")).unwrap_or(false);
                if names.contains(&n.as_str()) && in_macos {
                    return Ok(p);
                }
            }
        }
    }
    bail!("Chrome executable not found in {}", dir.display())
}

/// canonicalize without the Windows `\\?\` verbatim prefix (Chrome flags dislike it).
pub fn canon(p: &Path) -> std::io::Result<PathBuf> {
    let c = fs::canonicalize(p)?;
    let s = c.to_string_lossy();
    Ok(match s.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC") => PathBuf::from(rest),
        _ => c,
    })
}
