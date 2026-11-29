# browser-use-mcp

A **browser-use MCP server in one Rust binary**, with **Chrome built in**, a **live mirror** where you
watch every agent action, and **seamless takeover**: touch the mirror and you're driving, stop and the
agent resumes. Works on a phone (tap = mouse, field tap opens your phone keyboard, no extra input form).

- 🧠 **70 MCP tools**: navigation, snapshot refs, click/type/drag/fill_form/upload, dialogs, console, network,
  cookies & storage, emulation, PDF, traces, **raw CDP**, **extensions**, sessions/tabs/windows
- 🌐 **Built-in Chrome**: release binaries embed Chrome for Testing (Chromium on Linux arm64); nothing to install
- 👀 **Mirror**: live screencast + timeline + agent cursor; full **Chrome DevTools** for any tab
- 🧑 **Seamless takeover**: any tap, click, scroll or keypress in the mirror takes control instantly;
  agent calls wait; control returns after 4 s idle and the agent is told what you changed
- 📱 **Mobile-first**: tap/double-tap/long-press/drag/swipe/pinch; phone keyboard opens on the real field
- 🗂 **Profiles & sessions**: persistent profiles (logins survive restarts), incognito sessions, multi-tab, windows — all in SQLite
- 🧩 **Extensions**: install from Chrome Web Store / CRX / ZIP / folder, enable, disable, remove, open popup/options, chrome.storage
- ☁️ **Local or remote**: stdio for Claude Desktop/Code, Streamable HTTP for VPS/cloud, **built-in Cloudflare tunnel** (also startable by the agent: `tunnel_start`)
- 🧑‍💻 **Native mode** (`--native`): your installed Google Chrome, headful on a private Xvfb, non-root, minimal flags, nothing injected — see [docs/native-mode.md](docs/native-mode.md)
- 🔌 **Connect mode** (`--connect`): drive a browser that is already running — see [docs/connect-mode.md](docs/connect-mode.md)
- 🐳 **Container-safe**: falls back automatically when `/dev/shm` or the Chrome sandbox are unavailable (Codex cloud, Docker, CI)
- ⬆️ **Self-update**: `browser-use-mcp update` / `server_update`
- 🖥 **TUI dashboard** when run in a terminal (status, endpoints, QR code, sessions, live activity, logs)

## Install

**Latest release: [v0.3.0](https://github.com/goldfanatictrader/browser-use/releases/tag/v0.3.0)** ·
[all releases](https://github.com/goldfanatictrader/browser-use/releases) ·
[SHA256SUMS](https://github.com/goldfanatictrader/browser-use/releases/download/v0.3.0/SHA256SUMS.txt)

| Platform | full — Chrome + cloudflared built in | lite — downloads Chrome on first run |
|---|---|---|
| Linux x64 | [x86_64-unknown-linux-gnu.tar.gz](https://github.com/goldfanatictrader/browser-use/releases/download/v0.3.0/browser-use-mcp-v0.3.0-x86_64-unknown-linux-gnu.tar.gz) · 235 MB | [lite](https://github.com/goldfanatictrader/browser-use/releases/download/v0.3.0/browser-use-mcp-v0.3.0-x86_64-unknown-linux-gnu-lite.tar.gz) · 9 MB |
| Linux arm64 | [aarch64-unknown-linux-gnu.tar.gz](https://github.com/goldfanatictrader/browser-use/releases/download/v0.3.0/browser-use-mcp-v0.3.0-aarch64-unknown-linux-gnu.tar.gz) · 220 MB | [lite](https://github.com/goldfanatictrader/browser-use/releases/download/v0.3.0/browser-use-mcp-v0.3.0-aarch64-unknown-linux-gnu-lite.tar.gz) · 8 MB |
| macOS Apple Silicon | [aarch64-apple-darwin.tar.gz](https://github.com/goldfanatictrader/browser-use/releases/download/v0.3.0/browser-use-mcp-v0.3.0-aarch64-apple-darwin.tar.gz) · 229 MB | [lite](https://github.com/goldfanatictrader/browser-use/releases/download/v0.3.0/browser-use-mcp-v0.3.0-aarch64-apple-darwin-lite.tar.gz) · 8 MB |
| macOS Intel | [x86_64-apple-darwin.tar.gz](https://github.com/goldfanatictrader/browser-use/releases/download/v0.3.0/browser-use-mcp-v0.3.0-x86_64-apple-darwin.tar.gz) · 243 MB | [lite](https://github.com/goldfanatictrader/browser-use/releases/download/v0.3.0/browser-use-mcp-v0.3.0-x86_64-apple-darwin-lite.tar.gz) · 8 MB |
| Windows x64 | [x86_64-pc-windows-msvc.zip](https://github.com/goldfanatictrader/browser-use/releases/download/v0.3.0/browser-use-mcp-v0.3.0-x86_64-pc-windows-msvc.zip) · 242 MB | [lite](https://github.com/goldfanatictrader/browser-use/releases/download/v0.3.0/browser-use-mcp-v0.3.0-x86_64-pc-windows-msvc-lite.zip) · 9 MB |
| Windows ARM64 | [aarch64-pc-windows-msvc.zip](https://github.com/goldfanatictrader/browser-use/releases/download/v0.3.0/browser-use-mcp-v0.3.0-aarch64-pc-windows-msvc.zip) · 241 MB | [lite](https://github.com/goldfanatictrader/browser-use/releases/download/v0.3.0/browser-use-mcp-v0.3.0-aarch64-pc-windows-msvc-lite.zip) · 8 MB |

**full** works offline out of the box (recommended). **lite** is small but fetches Chrome for Testing on first
run; Linux arm64 lite needs `--chrome <path>` because Chrome for Testing has no arm64 Linux build.

### One-line install

Linux / macOS (auto-detects OS and CPU):

```bash
V=v0.3.0
case "$(uname -s)-$(uname -m)" in
  Linux-x86_64)  T=x86_64-unknown-linux-gnu ;;
  Linux-aarch64) T=aarch64-unknown-linux-gnu ;;
  Darwin-arm64)  T=aarch64-apple-darwin ;;
  Darwin-x86_64) T=x86_64-apple-darwin ;;
esac
curl -fL "https://github.com/goldfanatictrader/browser-use/releases/download/$V/browser-use-mcp-$V-$T.tar.gz" | tar -xz
sudo mv "browser-use-mcp-$V-$T/browser-use-mcp" /usr/local/bin/
xattr -d com.apple.quarantine /usr/local/bin/browser-use-mcp 2>/dev/null || true   # macOS only
browser-use-mcp --version
```

Windows (PowerShell):

```powershell
$V = "v0.3.0"
$T = if ($env:PROCESSOR_ARCHITECTURE -eq "ARM64") { "aarch64-pc-windows-msvc" } else { "x86_64-pc-windows-msvc" }
Invoke-WebRequest "https://github.com/goldfanatictrader/browser-use/releases/download/$V/browser-use-mcp-$V-$T.zip" -OutFile bum.zip
Expand-Archive bum.zip -DestinationPath "$env:LOCALAPPDATA\browser-use-mcp" -Force
& "$env:LOCALAPPDATA\browser-use-mcp\browser-use-mcp-$V-$T\browser-use-mcp.exe" --version
```

Linux servers need Chrome's shared libraries (`libnss3 libgbm1 libgtk-3-0 …`; full list in the `Dockerfile`).

## Connect to your agent

The binary configures agents for you (v0.3.0+):

```bash
browser-use-mcp agents                 # list supported agents (✓ = installed on this machine)
browser-use-mcp install claude-code    # write the config for one agent (a .bak of the old file is kept)
browser-use-mcp install all            # every agent found on this machine
browser-use-mcp config cursor          # only print the config, change nothing
```

Two ways to connect:

- **Local (stdio)** — the agent starts `browser-use-mcp` itself. Nothing else to run. This is the default of `install`.
- **To a running server** — the agent connects over HTTP to a server you started (TUI, VPS, Docker or tunnel).
  Add `--url https://HOST/mcp --token TOKEN` (both shown in the TUI and in the startup banner).
  Use this when several agents should share **one** browser and mirror, and for ChatGPT / claude.ai, which only connect to remote servers.

| Agent | Command | Mode | What it writes |
|---|---|---|---|
| Claude Code | `install claude-code` | local or remote | `claude mcp add --scope user browser …` |
| Claude Desktop | `install claude-desktop` | local | `claude_desktop_config.json` → `mcpServers` |
| claude.ai / Claude mobile | `config claude-web --url … --token …` | remote | steps: Settings → Connectors → Add custom connector |
| ChatGPT | `config chatgpt --url … --token …` | remote | steps: Settings → Apps → Advanced → Developer mode → Create app |
| Codex CLI / IDE / ChatGPT desktop | `install codex` | local or remote | `~/.codex/config.toml` → `[mcp_servers.browser]` |
| Cursor | `install cursor` | local or remote | `~/.cursor/mcp.json` |
| Windsurf | `install windsurf` | local or remote | `~/.codeium/windsurf/mcp_config.json` |
| VS Code (Copilot agent) | `install vscode` | local or remote | user `mcp.json` → `servers` |
| Cline | `install cline` | local or remote | `cline_mcp_settings.json` |
| Gemini CLI | `install gemini` | local or remote | `~/.gemini/settings.json` |
| Zed | `install zed` | local or remote | `settings.json` → `context_servers` |

Restart (or reload) the agent afterwards. Files with comments (JSONC) are never rewritten; the snippet is printed instead.

### ChatGPT and claude.ai (remote only)

Both need a public HTTPS URL, so start the server with the built-in tunnel (or on a VPS):

```bash
browser-use-mcp --tunnel           # TUI shows: MCP https://<random>.trycloudflare.com/mcp?token=…
```

- **ChatGPT**: Settings → Apps (Connectors) → Advanced settings → **Developer mode** on → **Create app** →
  paste the MCP URL **including `?token=…`**, Authentication: *No authentication*. In a chat: **+ → Developer mode** → enable it.
  Developer mode depends on your ChatGPT plan and workspace settings.
- **claude.ai**: Settings → **Connectors** → **Add custom connector** → paste the same URL. Enable it from the **+** menu in a chat;
  it then also works in the Claude mobile and desktop apps.

Quick-tunnel URLs change on every start; use `--tunnel-token` (named tunnel on your domain) or a VPS for a permanent URL.

### Manual config (any MCP client)

Local stdio:

```json
{ "mcpServers": { "browser": { "command": "/path/to/browser-use-mcp" } } }
```

Remote (Streamable HTTP):

```json
{ "mcpServers": { "browser": { "url": "https://HOST/mcp", "headers": { "Authorization": "Bearer TOKEN" } } } }
```

Clients without header support can use `https://HOST/mcp?token=TOKEN`.

## Run the server yourself

### From a terminal (TUI)

```bash
browser-use-mcp            # TUI + MCP at http://127.0.0.1:7878/mcp + mirror
```

Keys: `o` open mirror · `c` copy MCP URL · `m` copy mirror URL · `r` QR · `n` new session · `i` incognito · `h` hand back · `q` quit.
Point agents at it with `browser-use-mcp install <agent> --url http://127.0.0.1:7878/mcp`.

### Remote — VPS / cloud

```bash
browser-use-mcp --http 0.0.0.0:7878 --token "$(openssl rand -hex 16)" --public-url https://browser.example.com
```

- MCP: `https://browser.example.com/mcp` with `Authorization: Bearer <token>` (or `…/mcp?token=<token>`)
- Mirror: `https://browser.example.com/?token=<token>` (sets a cookie, then the link is clean)

Docker: `docker build -t browser-use-mcp . && docker run -p 7878:7878 -v bum:/data -e BUM_TOKEN=secret browser-use-mcp`

### Anywhere — built-in Cloudflare tunnel

```bash
browser-use-mcp --tunnel                       # quick tunnel → https://<random>.trycloudflare.com
browser-use-mcp --tunnel-token <TOKEN>         # named tunnel on your domain (Zero Trust → Tunnels)
```

A token is generated automatically whenever the server is reachable from outside. When an agent starts the
server over stdio, the mirror is at **http://127.0.0.1:7878** (the agent can also call `mirror_url`).

## Which browser?

| Mode | Browser | Good for |
|---|---|---|
| default | built-in Chrome for Testing, headless | automation, scraping, testing — works everywhere, nothing to install |
| `--native` | your installed Google Chrome, headful | sites that reject automated browsers (Google sign-in, banks); log in yourself once via the mirror |
| `--connect` | a browser that is already running | reusing an existing browser/profile (another app's WebView shim, a Chrome you started) |

All three keep every tool, the mirror and takeover; desktop-only features (extensions, DevTools, incognito)
depend on what the browser supports. Switch at runtime with `server_settings`.

## The mirror

| Gesture (phone) | In Chrome |
|---|---|
| tap | left click |
| double-tap | double click |
| long-press | right click |
| long-press, then drag | mouse drag (select text, sliders, drag & drop) |
| swipe | scroll (with momentum) |
| pinch | zoom the mirror only |
| tap a text field | **your phone keyboard opens**; typing, autocorrect, backspace go straight to the page |

Desktop: mouse, wheel and physical keyboard are forwarded 1:1 (paste works). Top bar: session ▾, tab ▾,
address bar, **Agent / You** pill (tap “You” to hand back now), activity (☰), menu (⋯): follow agent's tab,
new/close tab, new/incognito/close session, **DevTools**, **Extensions**.
JavaScript dialogs (alert/confirm/prompt) appear in the mirror and can be answered by you or the agent.

## Tools

| Area | Tools |
|---|---|
| Sessions & profiles | `session_create` `session_list` `session_select` `session_close` `profile_list` `profile_delete` |
| Tabs & windows | `tab_new` (`new_window`) `tab_list` `tab_select` `tab_close` |
| Navigation | `navigate` `back` `forward` `reload` `wait_for` (selector / text / url / network idle / time) |
| Reading | `snapshot` `read_text` `get_html` `screenshot` (page / full page / element) `pdf` |
| Interaction | `click` `hover` `drag` `type` `fill_form` `press` (combos, down/up, repeat) `scroll` `select_option` `upload_file` `handle_dialog` |
| Debugging | `console_messages` `network_requests` `network_request_detail` `evaluate` |
| Storage | `cookies_get` `cookies_set` `cookies_clear` `web_storage` `list_downloads` |
| Emulation & network | `emulate` (device, viewport, DPR, UA, geo, timezone, locale, dark mode, offline/3G, CPU) `set_extra_headers` `block_urls` |
| Developer mode | `cdp` (any DevTools Protocol method, page or browser) `dom_query` `computed_style` `performance_metrics` `trace_start` `trace_stop` |
| Extensions | `extension_install` `extension_list` `extension_remove` `extension_set_enabled` `extension_open` `extension_storage` |
| Server control (every CLI option) | `server_info` `server_settings` (headed, sandbox, window, idle hand-back, mirror quality, Chrome path, restore) `server_set_token` `server_set_public_url` `server_listen` `server_unlisten` `server_update` `chrome_install` |
| Tunnel | `tunnel_start` (quick or named) `tunnel_stop` `tunnel_status` |
| Agent setup | `agent_list` `agent_config` `agent_install` |
| Meta | `mirror_url` `human_status` |

Elements are addressed by `ref` numbers from `snapshot`, by CSS `selector`, or by `x`/`y`. All interaction
uses real mouse/keyboard events (visible in the mirror).

Everything the CLI can do is also a tool, so an agent can manage the server from chat. Example — an agent
running in a cloud sandbox (Codex cloud, Claude Code on the web, …): ask *“give me a link to watch the
browser”* → it calls `tunnel_start` and replies with a public mirror link you can open on your phone.

## Options

| Flag / env | Default | |
|---|---|---|
| `--http` / `BUM_HTTP` | – | Serve MCP over Streamable HTTP at `ADDR/mcp` |
| `--mirror` / `BUM_MIRROR` | `127.0.0.1:7878` | Mirror address (stdio mode) |
| `--token` / `BUM_TOKEN` | auto when public | Bearer token for `/mcp` and the mirror |
| `--public-url` / `BUM_PUBLIC_URL` | – | Base URL shown in links |
| `--tunnel`, `--tunnel-token` | off | Built-in Cloudflare tunnel |
| `--data-dir` / `BUM_DATA_DIR` | OS data dir | Profiles, Chrome, SQLite, downloads |
| `--headed` | off | Show a real Chrome window |
| `--window` | `1280x800` | Viewport |
| `--idle-release` | `4` | Seconds of human inactivity before the agent resumes |
| `--jpeg-quality` | `70` | Mirror quality |
| `--native` | off | Installed Google Chrome, headful (Xvfb if needed), non-root, minimal flags, no injection |
| `--connect URL` | – | Drive an already-running browser (`ws://…/devtools/browser` or `http://host:9222`) |
| `--stealth` | off | Built-in Chrome only: mask the headless user agent and `navigator.webdriver` |
| `--stdio`, `--no-tui`, `--no-restore`, `--install-chrome`, `--no-sandbox` | | |

Settings changed with `server_settings` are saved to `<data-dir>/settings.json`; CLI flags override them.

## Update

```bash
browser-use-mcp update --check   # is there a newer release?
browser-use-mcp update           # download the same OS/CPU + full/lite build, verify SHA256, replace this binary
```

Agents can do the same with the `server_update` tool. Restart the server (or reconnect the agent) afterwards.

## Releasing

CI does not build on ordinary pushes. To publish a release, bump `version` in `Cargo.toml`, push, then either
open **Actions → build & release → Run workflow**, or push a tag (`git tag v0.3.0 && git push origin v0.3.0`).
The workflow builds all 6 targets (full + lite) and publishes the GitHub release.

## Build from source

```bash
cargo build --release                         # lite
BUM_CHROME_ZIP=chrome.zip BUM_CLOUDFLARED_BIN=cloudflared cargo build --release   # full
```

See [`docs/spec.md`](docs/spec.md) for the architecture and [`docs/ux.md`](docs/ux.md) for the mirror UX.
