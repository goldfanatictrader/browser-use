# Native mode

Run the **installed Google Chrome** the way a person would, and control it over CDP.
Use it for sites that reject automated browsers (e.g. Google sign-in).

```bash
browser-use-mcp --native
```

From chat: `server_settings { native: true }` (switches the running server; sessions are reopened on the new backend).

## What it does

| | |
|---|---|
| Browser | installed Google Chrome (`/usr/bin/google-chrome`, `/Applications/Google Chrome.app`, `Program Files\Google\Chrome`), or `chrome_path`. Chrome is never bundled (Google's license forbids redistribution). Falls back to an installed Chromium. |
| Window | headful. On Linux without `DISPLAY`, a private **Xvfb** is started (`:90`+, `-nolisten tcp`) and stopped on shutdown. |
| User | when the server runs as root, Chrome runs as **nobody** with its own `HOME`/`XDG_*` inside the profile dir (Chrome refuses root without `--no-sandbox`). |
| Flags | only `--user-data-dir --remote-debugging-address=127.0.0.1 --remote-debugging-port=0 --no-first-run --no-default-browser-check --window-size`; `--enable-unsafe-extension-debugging` only when the profile has extensions. |
| Profiles | `<data-dir>/native-profiles/<profile>` — persistent, never wiped. |
| Not done | no `--enable-automation`, no `--disable-blink-features`, no user-agent/timezone/locale/device overrides (the `emulate` tool refuses them), no `Page.addScriptToEvaluateOnNewDocument`, no `Target.setAutoAttach(waitForDebuggerOnStart)`, no certificate-error override. The CDP library runs in a patched "minimal" mode for this (`vendor/chromiumoxide`). |
| Input | real `Input.*` mouse/keyboard events; text via `Input.insertText`. |
| Extensions | loaded with `Extensions.loadUnpacked`. |
| Mirror / takeover | same as always (screencast of the real window). |

There is no guarantee any site accepts it — it is simply an ordinary Chrome. Log in yourself through the
mirror (2FA on your phone), then the session stays in the profile.

## Requirements (Linux server)

```bash
sudo apt install xvfb
wget https://dl.google.com/linux/direct/google-chrome-stable_current_amd64.deb && sudo apt install ./google-chrome-stable_current_amd64.deb
```

Google Chrome for Linux exists for x86_64 only; on arm64 install `chromium`.
