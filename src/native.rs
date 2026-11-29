//! Native mode: the installed Google Chrome, headful (private Xvfb when there is no display),
//! run as a non-root user with its own HOME/XDG dirs and only the minimal flags, then attached over CDP.
//! Nothing is injected or overridden (no user-agent, scripts, emulation, certificate overrides).
use anyhow::{Context, Result, anyhow, bail};
use std::{
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::Mutex,
    time::{Duration, Instant},
};

/// Installed Google Chrome (branded), if any.
pub fn system_chrome() -> Option<PathBuf> {
    let mut c: Vec<PathBuf> = vec![];
    if cfg!(target_os = "macos") {
        c.push("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome".into());
        if let Some(h) = dirs::home_dir() {
            c.push(h.join("Applications/Google Chrome.app/Contents/MacOS/Google Chrome"));
        }
    } else if cfg!(windows) {
        for v in ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"] {
            if let Some(b) = std::env::var_os(v) {
                c.push(PathBuf::from(b).join(r"Google\Chrome\Application\chrome.exe"));
            }
        }
    } else {
        for p in ["/usr/bin/google-chrome-stable", "/usr/bin/google-chrome", "/opt/google/chrome/chrome", "/usr/bin/chromium", "/usr/bin/chromium-browser", "/snap/bin/chromium"] {
            c.push(p.into());
        }
    }
    c.into_iter().find(|p| p.exists())
}

pub fn install_hint() -> &'static str {
    if cfg!(target_os = "macos") {
        "Install Google Chrome from https://www.google.com/chrome/"
    } else if cfg!(windows) {
        "Install Google Chrome from https://www.google.com/chrome/"
    } else {
        "Install it, e.g. on Debian/Ubuntu:\n  wget https://dl.google.com/linux/direct/google-chrome-stable_current_amd64.deb && sudo apt install ./google-chrome-stable_current_amd64.deb\n(or pass chrome_path / --chrome)"
    }
}

/// A private Xvfb display shared by all native Chromes of this server.
pub struct VirtualDisplay {
    pub display: String,
    child: Child,
}
impl Drop for VirtualDisplay {
    fn drop(&mut self) {
        let _ = self.child.kill();
    }
}

static XVFB: Mutex<Option<VirtualDisplay>> = Mutex::new(None);

/// DISPLAY to use: the existing one, or a private Xvfb started on demand (Linux).
pub fn display(w: u32, h: u32) -> Result<Option<String>> {
    if !cfg!(target_os = "linux") {
        return Ok(None);
    }
    if let Ok(d) = std::env::var("DISPLAY")
        && !d.is_empty()
    {
        return Ok(Some(d));
    }
    let mut g = XVFB.lock().unwrap();
    if let Some(v) = g.as_ref() {
        return Ok(Some(v.display.clone()));
    }
    let xvfb = which("Xvfb").ok_or_else(|| {
        anyhow!("no display and Xvfb is not installed (Debian/Ubuntu: sudo apt install xvfb)")
    })?;
    let n = (90..200)
        .find(|n| !Path::new(&format!("/tmp/.X11-unix/X{n}")).exists() && !Path::new(&format!("/tmp/.X{n}-lock")).exists())
        .ok_or_else(|| anyhow!("no free X display number"))?;
    let (sw, sh) = (w.max(1920), h.max(1080));
    let child = Command::new(xvfb)
        .args([format!(":{n}"), "-screen".into(), "0".into(), format!("{sw}x{sh}x24"), "-nolisten".into(), "tcp".into(), "-ac".into()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .context("start Xvfb")?;
    let sock = format!("/tmp/.X11-unix/X{n}");
    let t0 = Instant::now();
    while !Path::new(&sock).exists() {
        if t0.elapsed() > Duration::from_secs(5) {
            bail!("Xvfb did not start");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let disp = format!(":{n}");
    tracing::info!("started private Xvfb on {} ({sw}x{sh})", disp);
    *g = Some(VirtualDisplay { display: disp.clone(), child });
    Ok(Some(disp))
}

fn which(bin: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?).map(|d| d.join(bin)).find(|p| p.is_file())
}

#[cfg(unix)]
fn nobody() -> (u32, u32) {
    let passwd = std::fs::read_to_string("/etc/passwd").unwrap_or_default();
    passwd
        .lines()
        .find(|l| l.starts_with("nobody:"))
        .and_then(|l| {
            let f: Vec<&str> = l.split(':').collect();
            Some((f.get(2)?.parse().ok()?, f.get(3)?.parse().ok()?))
        })
        .unwrap_or((65534, 65534))
}

#[cfg(unix)]
fn chown_tree(p: &Path, uid: u32, gid: u32) {
    let _ = std::os::unix::fs::lchown(p, Some(uid), Some(gid));
    if let Ok(rd) = std::fs::read_dir(p) {
        for e in rd.flatten() {
            if e.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                chown_tree(&e.path(), uid, gid);
            } else {
                let _ = std::os::unix::fs::lchown(e.path(), Some(uid), Some(gid));
            }
        }
    }
}

pub struct Spawned {
    pub child: Child,
    pub ws: String,
    pub as_user: String,
}

/// Start Chrome natively and return its DevTools websocket URL.
pub fn spawn(exe: &Path, profile_dir: &Path, window: (u32, u32), display: Option<String>, extensions: bool) -> Result<Spawned> {
    let home = profile_dir.join("home");
    for d in [home.join(".config"), home.join(".cache"), home.join(".local/share")] {
        std::fs::create_dir_all(&d)?;
    }
    let mut cmd = Command::new(exe);
    cmd.arg(format!("--user-data-dir={}", profile_dir.display()))
        .arg("--remote-debugging-address=127.0.0.1")
        .arg("--remote-debugging-port=0")
        .arg("--no-first-run")
        .arg("--no-default-browser-check")
        .arg(format!("--window-size={},{}", window.0, window.1));
    if extensions {
        cmd.arg("--enable-unsafe-extension-debugging"); // needed for Extensions.loadUnpacked
    }
    cmd.arg("about:blank")
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env("XDG_CACHE_HOME", home.join(".cache"))
        .env("XDG_DATA_HOME", home.join(".local/share"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    if let Some(d) = &display {
        cmd.env("DISPLAY", d).env_remove("XAUTHORITY");
    }
    let mut as_user = "current user".to_string();
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        if crate::running_as_root() {
            // Chrome refuses to run as root (without --no-sandbox); use an unprivileged user like a normal desktop
            let (uid, gid) = nobody();
            chown_tree(profile_dir, uid, gid);
            cmd.uid(uid).gid(gid);
            as_user = format!("nobody ({uid})");
        }
    }
    let mut child = cmd.spawn().with_context(|| format!("start {}", exe.display()))?;
    let stderr = child.stderr.take().ok_or_else(|| anyhow!("no stderr"))?;
    let (tx, rx) = std::sync::mpsc::channel::<String>();
    std::thread::spawn(move || {
        let mut tail = vec![];
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            if let Some(i) = line.find("ws://") {
                let _ = tx.send(line[i..].trim().to_string());
            } else if tail.len() < 30 {
                tail.push(line);
                let _ = tx.send(format!("LOG {}", tail.last().unwrap()));
            }
        }
    });
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut log = vec![];
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        match rx.recv_timeout(left.min(Duration::from_millis(200))) {
            Ok(l) if l.starts_with("ws://") => return Ok(Spawned { child, ws: l, as_user }),
            Ok(l) => log.push(l.trim_start_matches("LOG ").to_string()),
            Err(_) => {}
        }
        if let Ok(Some(st)) = child.try_wait() {
            bail!("Chrome exited ({st}) before DevTools was ready:\n{}", log.join("\n"));
        }
        if left.is_zero() {
            let _ = child.kill();
            bail!("Chrome did not open DevTools within 30s:\n{}", log.join("\n"));
        }
    }
}

/// Stop the private Xvfb (statics are not dropped at process exit).
pub fn shutdown_display() {
    if let Ok(mut g) = XVFB.lock() {
        g.take();
    }
}
