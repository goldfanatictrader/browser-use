# browser-mirror-mcp — Spec

Single Rust binary: a **browser-use MCP server** with built-in Chrome, plus a
**live mirror** web UI where a human watches every agent action and can
**take over seamlessly** (desktop or mobile).

## 1. Goals

| # | Requirement | How |
|---|---|---|
| G1 | Browser-use MCP for agents | MCP tools over CDP (chromiumoxide) |
| G2 | Chrome built in | Release builds embed Chrome for Testing (Linux arm64: Playwright Chromium) via `include_bytes!`; extracted to the data dir on first run. Lite builds download Chrome for Testing once. |
| G3 | Mirror to monitor agent | `Page.startScreencast` JPEG frames → WebSocket → canvas; live action timeline |
| G4 | Seamless takeover | Any human input in the mirror instantly grabs control; agent calls wait; auto-release after idle (default 4 s) or tapping the “You” pill; agent is told what the human changed |
| G5 | Tap = real mouse | Tap→click, double-tap→dblclick, long-press→right-click, long-press+drag→mouse drag, swipe→wheel, pinch→zoom mirror only |
| G6 | Mobile keyboard opens on field tap, **no custom form** | Server streams an "editable map" (rects + input type). On tap inside an editable rect the mirror focuses an invisible, caret-less input placed exactly over the field *inside the same user gesture* (iOS-safe). Text is diffed and sent as `Input.insertText` / key events. User only ever sees the real page. |
| G7 | Local or remote | `stdio` (local Claude Desktop/Code) or `--http` Streamable HTTP at `/mcp`; mirror on the same port; Bearer token |
| G8 | Multi profile, incognito, persistent | Profile = own `user-data-dir` + own Chrome process. Incognito = `Target.createBrowserContext` (disposed on close) |
| G9 | Session / tab / window management | Sessions own tabs; tabs can open in new windows |
| G10 | SQLite | `rusqlite` bundled: profiles, sessions, tabs, actions, takeovers, extensions |
| G11 | Full tool set | Playwright/DevTools-MCP parity: forms, drag, upload, dialogs, console, network (+bodies), cookies, storage, emulation, PDF, traces |
| G12 | Developer mode | Raw `cdp` tool; DevTools frontend + per-tab CDP websocket proxied through the mirror port |
| G13 | Extensions | Install (Web Store / CRX / ZIP / folder), remove, enable/disable, popup/options, chrome.storage; `--load-extension` + profile restart |
| G14 | Cloudflare tunnel | cloudflared embedded; quick tunnel or named tunnel token |
| G15 | TUI | ratatui dashboard when started from a terminal; stdio mode stays silent |
| G16 | Multi-platform release | GitHub Actions: Linux/macOS/Windows × x64/arm64, full + lite |

## 2. Architecture

```
            ┌──────────── browser-mirror-mcp (one process) ─────────────┐
 Agent ──►  │ MCP (stdio | Streamable HTTP /mcp)                        │
            │   └─ Tools ─► Control gate (agent | human) ─► Manager     │
            │                                         ├─ Chrome[profile A] (persistent)
 Human ──►  │ Mirror (HTTP / + WS /ws)                ├─ Chrome[profile B]
  phone/PC  │   ├─ screencast frames  ◄── CDP ─────── └─ Chrome[_incognito] + contexts
            │   ├─ action timeline ◄── EventBus                         │
            │   └─ input (mouse/touch/keys) ─► Control gate ─► CDP Input│
            │ SQLite (data_dir/state.db)                                │
            └───────────────────────────────────────────────────────────┘
```

### Data model (SQLite)
- `profiles(name PK, kind['persistent'|'incognito'], created_at)`
- `sessions(id PK, profile, incognito, label, status['open'|'closed'], created_at, closed_at)`
- `tabs(target_id PK, session_id, window_id, url, title, opened_at, closed_at)`
- `actions(id PK, ts, session_id, tab_id, actor['agent'|'human'|'system'], tool, args_json, result, ok, duration_ms)`
- `takeovers(id PK, session_id, started_at, ended_at, summary)`
- `extensions(profile, ext_id, path, name, version, source, enabled, created_at)`

Persistent sessions: on restart, `open` sessions of persistent profiles are re-attached
(Chrome reopens profile; tabs listed from the live browser). Incognito sessions are marked closed.

## 3. MCP tools

Session: `session_create{profile?, incognito?, label?}`, `session_list`, `session_close{session_id}`,
`profile_list`, `profile_create{name}`, `profile_delete{name}`.
Tabs/windows: `tab_new{session_id?, url?, new_window?}`, `tab_list`, `tab_select{tab_id}`, `tab_close{tab_id}`.
Navigation: `navigate{url}`, `back`, `forward`, `reload`.
Interaction: `click{selector? | x,y}`, `type{text, selector?, submit?}`, `press{key}`, `scroll{dx,dy}`,
`hover{selector? | x,y}`, `select_option{selector, value}`.
Read: `snapshot` (numbered interactive elements + text), `read_text`, `screenshot`, `evaluate{js}`,
`wait_for{selector?|text?, timeout_ms}`.
Meta: `mirror_url` (returns mirror link), `human_status`.

Every tool acts on the **current tab** of the **current session** unless given ids.
If no session exists, a default session (profile `default`) is auto-created.

Every result appends a *human-activity note* if the human touched the session since the
agent's last call (e.g. "Human took over 12s: clicked 3×, typed 14 chars, navigated to …").

## 4. Control gate (seamless takeover)

State per session: `Agent` | `Human{last_input}`.
- Any mirror input event → `Human` (instant, no button). Agent's in-flight CDP command finishes; new agent tool calls wait.
- Human idle ≥ `--idle-release` (4 s) or tapping the “You” pill / menu “Hand back” → `Agent`. Waiting calls resume.
- Agent calls that wait > 120 s return a tool error "human still in control" so the agent can retry.

## 5. Mirror UX

- Fullscreen canvas, aspect-correct, letterboxed. Top bar (auto-hides): session ▾, tab ▾, URL, status pill (🤖 Agent / 🧑 You).
- Timeline drawer (right on desktop, bottom sheet on mobile): actor icon, tool, args, ms, ✓/✗.
- Agent cursor ghost + ripple at each agent click; typed text badge.
- Gestures per G5. Desktop: mouse/keyboard/wheel forwarded 1:1; physical keyboard keys forwarded.
- Keyboard (G6): invisible input overlay (opacity 0, `caret-color: transparent`, font-size 16px to stop iOS zoom),
  `type`/`inputmode`/`enterkeyhint` copied from the remote field. Diff algorithm handles autocorrect, IME, predictive text.
- Auth: remote mode needs `?token=` once; stored in cookie.

## 6. CLI

```
browser-mirror-mcp                       # stdio MCP + mirror at http://127.0.0.1:7878
browser-mirror-mcp --http 0.0.0.0:7878 --token SECRET --headless   # remote/VPS
  --data-dir DIR  --chrome PATH  --headless  --idle-release 4  --mirror-port 7878
```

## 7. Efficiency
- Screencast only while a mirror watches a tab; stops when the last viewer leaves.
- Frames go out as binary JPEG; a lagging viewer drops stale frames instead of queueing.
- Editable-field map refreshed at most 4×/s and only when frames change.
- One Chrome process per persistent profile; all incognito sessions share one process via browser contexts.
- Console/network buffers are bounded ring buffers; release builds use LTO + strip.

## 8. Non-goals (v1)
Multi-user accounts, recording to video, extension installation UI.
