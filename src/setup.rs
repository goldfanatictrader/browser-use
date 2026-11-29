//! `install` / `config`: connect this server to agent apps (Claude, ChatGPT, Codex, Cursor, …).
//! Local agents launch the binary over stdio; remote agents get the Streamable HTTP URL.
use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

pub const CLIENTS: &[(&str, &str)] = &[
    ("claude-code", "Claude Code (CLI)"),
    ("claude-desktop", "Claude Desktop app"),
    ("claude-web", "claude.ai / Claude mobile (custom connector, remote)"),
    ("chatgpt", "ChatGPT (developer mode app, remote)"),
    ("codex", "OpenAI Codex CLI / IDE / ChatGPT desktop"),
    ("cursor", "Cursor"),
    ("windsurf", "Windsurf"),
    ("vscode", "VS Code (GitHub Copilot agent)"),
    ("cline", "Cline (VS Code extension)"),
    ("gemini", "Gemini CLI"),
    ("zed", "Zed"),
];

pub struct Target {
    pub name: String,
    /// Remote MCP URL (…/mcp). None → local stdio launch of this binary.
    pub url: Option<String>,
    pub token: Option<String>,
    pub exe: String,
    pub args: Vec<String>,
}

impl Target {
    fn url_with_token(&self) -> Option<String> {
        let u = self.url.as_ref()?;
        Some(match &self.token {
            Some(t) if !u.contains("token=") => format!("{u}{}token={t}", if u.contains('?') { '&' } else { '?' }),
            _ => u.clone(),
        })
    }
    fn headers(&self) -> Value {
        match &self.token {
            Some(t) => json!({ "Authorization": format!("Bearer {t}") }),
            None => json!({}),
        }
    }
}

fn home() -> PathBuf {
    dirs::home_dir().unwrap_or_else(|| PathBuf::from("."))
}

fn vscode_user_dir() -> PathBuf {
    if cfg!(target_os = "macos") {
        home().join("Library/Application Support/Code/User")
    } else if cfg!(windows) {
        dirs::config_dir().unwrap_or_else(home).join("Code").join("User")
    } else {
        dirs::config_dir().unwrap_or_else(|| home().join(".config")).join("Code").join("User")
    }
}

pub fn config_path(client: &str) -> Option<PathBuf> {
    Some(match client {
        "claude-desktop" => {
            if cfg!(target_os = "macos") {
                home().join("Library/Application Support/Claude/claude_desktop_config.json")
            } else {
                dirs::config_dir()?.join("Claude").join("claude_desktop_config.json")
            }
        }
        "cursor" => home().join(".cursor").join("mcp.json"),
        "windsurf" => home().join(".codeium").join("windsurf").join("mcp_config.json"),
        "vscode" => vscode_user_dir().join("mcp.json"),
        "cline" => vscode_user_dir().join("globalStorage/saoudrizwan.claude-dev/settings/cline_mcp_settings.json"),
        "gemini" => home().join(".gemini").join("settings.json"),
        "codex" => home().join(".codex").join("config.toml"),
        "zed" => dirs::config_dir().unwrap_or_else(|| home().join(".config")).join("zed").join("settings.json"),
        _ => return None,
    })
}

/// Is the client installed on this machine (its config dir exists or its CLI is on PATH)?
pub fn detected(client: &str) -> bool {
    match client {
        "claude-code" => on_path("claude"),
        "chatgpt" | "claude-web" => true,
        "codex" => on_path("codex") || config_path("codex").and_then(|p| p.parent().map(Path::exists)).unwrap_or(false),
        "gemini" => on_path("gemini") || config_path("gemini").and_then(|p| p.parent().map(Path::exists)).unwrap_or(false),
        c => config_path(c).and_then(|p| p.parent().map(|d| d.exists())).unwrap_or(false),
    }
}

fn on_path(bin: &str) -> bool {
    let exts: &[&str] = if cfg!(windows) { &[".exe", ".cmd", ".bat", ""] } else { &[""] };
    std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).any(|d| exts.iter().any(|e| d.join(format!("{bin}{e}")).is_file())))
        .unwrap_or(false)
}

/// JSON entry for "mcpServers"-style clients.
fn entry(client: &str, t: &Target) -> Value {
    match (&t.url, client) {
        (None, "vscode") => json!({ "type": "stdio", "command": t.exe, "args": t.args }),
        (None, "zed") => json!({ "source": "custom", "command": t.exe, "args": t.args }),
        (None, _) => json!({ "command": t.exe, "args": t.args }),
        (Some(u), "vscode") => json!({ "type": "http", "url": u, "headers": t.headers() }),
        (Some(u), "windsurf") => json!({ "serverUrl": u, "headers": t.headers() }),
        (Some(u), "gemini") => json!({ "httpUrl": u, "headers": t.headers() }),
        (Some(u), "cline") => json!({ "type": "streamableHttp", "url": u, "headers": t.headers() }),
        (Some(_), "zed") => json!({ "url": t.url_with_token() }),
        (Some(u), _) => json!({ "url": u, "headers": t.headers() }),
    }
}

fn root_key(client: &str) -> &'static str {
    match client {
        "vscode" => "servers",
        "zed" => "context_servers",
        _ => "mcpServers",
    }
}

/// Text the user can paste (also what `install` writes).
pub fn snippet(client: &str, t: &Target) -> Result<String> {
    let q = |s: &str| if s.contains(' ') { format!("\"{s}\"") } else { s.to_string() };
    Ok(match client {
        "claude-code" => match &t.url {
            None => format!("claude mcp add --scope user {} -- {} {}", t.name, q(&t.exe), t.args.join(" ")).trim_end().to_string(),
            Some(u) => {
                let mut s = format!("claude mcp add --scope user --transport http {} {u}", t.name);
                if let Some(tok) = &t.token {
                    s.push_str(&format!(" --header \"Authorization: Bearer {tok}\""));
                }
                s
            }
        },
        "chatgpt" => {
            let u = t.url_with_token().ok_or_else(|| anyhow!(remote_hint("ChatGPT")))?;
            format!(
                "ChatGPT → Settings → Apps (Connectors) → Advanced settings → turn on Developer mode\n\
                 → Create app:\n  Name: {}\n  MCP server URL: {u}\n  Authentication: No authentication (the token is in the URL)\n\
                 Then in a chat: + → Developer mode → enable \"{}\".",
                t.name, t.name
            )
        }
        "claude-web" => {
            let u = t.url_with_token().ok_or_else(|| anyhow!(remote_hint("claude.ai")))?;
            format!(
                "claude.ai → Settings → Connectors → Add custom connector:\n  Name: {}\n  Remote MCP server URL: {u}\n\
                 Then enable it from the tools (+) menu in a chat. It also appears in the Claude mobile and desktop apps.",
                t.name
            )
        }
        "codex" => {
            let mut doc = toml_edit::DocumentMut::new();
            codex_table(&mut doc, t);
            let cli = match &t.url {
                None => format!("codex mcp add {} -- {} {}", t.name, q(&t.exe), t.args.join(" ")),
                Some(u) => format!("codex mcp add {} --url {}", t.name, t.url_with_token().unwrap_or(u.clone())),
            };
            format!("# ~/.codex/config.toml\n{}\n# or: {}", doc.to_string().trim(), cli.trim_end())
        }
        c => {
            let mut root = serde_json::Map::new();
            root.insert(t.name.clone(), entry(c, t));
            let v = json!({ root_key(c): root });
            let path = config_path(c).map(|p| p.display().to_string()).unwrap_or_default();
            format!("// {path}\n{}", serde_json::to_string_pretty(&v)?)
        }
    })
}

fn remote_hint(app: &str) -> String {
    format!(
        "{app} connects to remote servers only: give --url https://<host>/mcp (and --token), \
         e.g. after starting `browser-use-mcp --tunnel` or on a VPS with --http"
    )
}

fn codex_table(doc: &mut toml_edit::DocumentMut, t: &Target) {
    use toml_edit::{Item, Table, value};
    if doc.get("mcp_servers").is_none() {
        let mut tb = Table::new();
        tb.set_implicit(true);
        doc["mcp_servers"] = Item::Table(tb);
    }
    let mut s = Table::new();
    match &t.url {
        None => {
            s["command"] = value(t.exe.clone());
            let mut arr = toml_edit::Array::new();
            for a in &t.args {
                arr.push(a.clone());
            }
            s["args"] = value(arr);
        }
        Some(u) => {
            s["url"] = value(u.clone());
            if let Some(tok) = &t.token {
                let mut h = toml_edit::InlineTable::new();
                h.insert("Authorization", format!("Bearer {tok}").into());
                s["http_headers"] = value(h);
            }
        }
    }
    s["tool_timeout_sec"] = value(180);
    doc["mcp_servers"][&t.name] = Item::Table(s);
}

/// Write the config for one client. Returns a human-readable result line.
pub fn install(client: &str, t: &Target) -> Result<String> {
    match client {
        "chatgpt" | "claude-web" => Ok(format!("{}\n", snippet(client, t)?)),
        "claude-code" => {
            let cmd = snippet(client, t)?;
            if !on_path("claude") {
                return Ok(format!("`claude` not found on PATH. Run this once Claude Code is installed:\n  {cmd}"));
            }
            let mut args: Vec<String> = vec!["mcp".into(), "add".into(), "--scope".into(), "user".into()];
            match &t.url {
                None => {
                    args.extend([t.name.clone(), "--".into(), t.exe.clone()]);
                    args.extend(t.args.iter().cloned());
                }
                Some(u) => {
                    args.extend(["--transport".into(), "http".into(), t.name.clone(), u.clone()]);
                    if let Some(tok) = &t.token {
                        args.extend(["--header".into(), format!("Authorization: Bearer {tok}")]);
                    }
                }
            }
            let _ = std::process::Command::new("claude").args(["mcp", "remove", "--scope", "user", &t.name]).output();
            let out = std::process::Command::new("claude").args(&args).output().context("run claude")?;
            if !out.status.success() {
                bail!("claude mcp add failed: {}", String::from_utf8_lossy(&out.stderr).trim());
            }
            Ok(format!("✓ Claude Code: added `{}` (user scope). Check with `claude mcp list`.", t.name))
        }
        "codex" => {
            let path = config_path("codex").unwrap();
            let text = std::fs::read_to_string(&path).unwrap_or_default();
            let mut doc: toml_edit::DocumentMut = text.parse().with_context(|| format!("parse {}", path.display()))?;
            codex_table(&mut doc, t);
            write_with_backup(&path, &text, &doc.to_string())?;
            Ok(format!("✓ Codex: wrote [mcp_servers.{}] to {}", t.name, path.display()))
        }
        c => {
            let path = config_path(c).ok_or_else(|| anyhow!("unknown client `{c}`"))?;
            let text = std::fs::read_to_string(&path).unwrap_or_default();
            let mut v: Value = if text.trim().is_empty() {
                json!({})
            } else {
                match serde_json::from_str(&text) {
                    Ok(v) => v,
                    Err(_) => {
                        // JSONC (comments) — don't risk mangling the user's file
                        return Ok(format!(
                            "{} has comments/trailing commas, so it was left untouched. Add this to it:\n{}",
                            path.display(),
                            snippet(c, t)?
                        ));
                    }
                }
            };
            if !v.is_object() {
                bail!("{} is not a JSON object", path.display());
            }
            let key = root_key(c);
            if !v[key].is_object() {
                v[key] = json!({});
            }
            v[key][&t.name] = entry(c, t);
            write_with_backup(&path, &text, &(serde_json::to_string_pretty(&v)? + "\n"))?;
            let restart = match c {
                "claude-desktop" => " Restart Claude Desktop.",
                "cursor" | "windsurf" | "vscode" | "cline" | "zed" => " Reload the editor window.",
                _ => "",
            };
            Ok(format!("✓ {}: wrote `{}` to {}.{restart}", label(c), t.name, path.display()))
        }
    }
}

fn label(c: &str) -> &str {
    CLIENTS.iter().find(|(k, _)| *k == c).map(|(_, v)| *v).unwrap_or(c)
}

fn write_with_backup(path: &Path, old: &str, new: &str) -> Result<()> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    if !old.is_empty() {
        std::fs::write(path.with_extension(format!("{}.bak", path.extension().and_then(|e| e.to_str()).unwrap_or("cfg"))), old)?;
    }
    std::fs::write(path, new)?;
    Ok(())
}

pub fn list() -> String {
    let mut s = String::from("Agents (✓ = found on this machine):\n");
    for (k, v) in CLIENTS {
        s.push_str(&format!("  {} {:<15} {}\n", if detected(k) { "✓" } else { " " }, k, v));
    }
    s.push_str(
        "\nLocal:   browser-use-mcp install <agent>          (or `install all` for every ✓ agent)\n\
         Remote:  browser-use-mcp install <agent> --url https://HOST/mcp --token TOKEN\n\
         Print only: browser-use-mcp config <agent> [--url … --token …]\n",
    );
    s
}
