# Connect mode

Drive a browser that is **already running** instead of launching the built-in Chrome.

Main use: the Linux runtime on an Android phone, where Sutradara's CdpShim exposes the phone's real
Android WebView (GPU-rendered, already signed in) at `ws://127.0.0.1:9223/devtools/browser`.
Also works with any Chrome/Chromium/Edge started with `--remote-debugging-port`.

## Usage

```bash
browser-use-mcp --connect ws://127.0.0.1:9223/devtools/browser
browser-use-mcp --connect http://127.0.0.1:9222          # DevTools HTTP endpoint (resolves /json/version)
```

From chat: `browser_connect { url }` / `browser_disconnect` (persisted like other settings).

## Behaviour

| Area | Connect mode |
|---|---|
| Launch / restart Chrome | never — the external browser is never closed by this server |
| Profiles | one: `connected` (the browser's own profile/cookie store) |
| Sessions / tabs / windows | ✓ (tabs = targets created through the endpoint) |
| Existing tabs | adopted into the first session |
| Incognito | only if the endpoint supports `Target.createBrowserContext`; otherwise a clear error |
| Mirror | `Page.startScreencast`; falls back to `Page.captureScreenshot` polling (~6 fps) when no frames arrive |
| Takeover, gestures, phone keyboard | ✓ (CDP `Input.*`) |
| Agent tools (navigate, snapshot, click, type, forms, cookies, …) | ✓ where the endpoint implements the CDP method |
| User agent / `navigator.webdriver` | untouched — the browser is used as-is |
| Extensions, downloads dir, DevTools frontend, `chrome://` pages | not available (desktop-Chrome features) — tools explain why |
| Disconnect | the session state stays in SQLite; reconnect re-adopts open tabs |

Unsupported CDP methods surface as tool errors naming the method, so the agent can fall back.
