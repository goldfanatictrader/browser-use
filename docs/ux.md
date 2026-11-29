# Mirror UX & UI flow

## Layout
```
┌──────────────────────────────────────────────────────────────┐
│ [session ▾] [tab ▾] ‹ › ⟳ [ address / search      ] (●Agent) ☰ ⋯ │  top bar
├───────────────────────────────────────────────┬──────────────┤
│ 🧑 You're in control — agent paused … (banner) │ Activity     │
│                                               │ 🤖 click ✓   │
│      live page (canvas, aspect-fit)           │ 🤖 type  …   │
│      ▲ agent cursor + ripple + tool tag       │ 🧑 click     │
│                                               │ ⚙ handback   │
└───────────────────────────────────────────────┴──────────────┘
```
Phone (< 820 px): activity becomes a bottom sheet toggled with ☰; back/forward/reload move into the menu area.

## Flows
1. **Watch** — open the mirror (link / QR in the TUI). “Follow agent's tab” is on: the view jumps to whatever
   tab the agent works in. Pending agent calls show a spinner; finished ones show ✓/✗, duration, args.
2. **Take over** — touch anything. The pill turns pink (“You”), a banner explains the agent is paused.
   No button, no mode switch. The agent's next call waits.
3. **Type** — tap a field: the phone keyboard opens immediately over the real field (an invisible input that
   mirrors the field's type/inputmode/enterkeyhint). Text, autocorrect and backspace stream into Chrome.
   Tap elsewhere → keyboard closes.
4. **Hand back** — stop for 4 s, or tap the pill. The agent resumes and its next result starts with
   `[human] Human took control for 9s (2 clicks, typed 14 chars). Page is now: …`.
5. **Dialogs** — alert/confirm/prompt show as a sheet; whoever answers first (you or the agent) wins.
6. **Developer** — ⋯ → DevTools opens Chrome DevTools for the watched tab in a new browser tab;
   ⋯ → Extensions opens `chrome://extensions` (developer mode, load unpacked) inside the mirror.
7. **Sessions** — session ▾ lists persistent and 🕶 incognito sessions; “＋ New session / Incognito” create one;
   tab ▾ lists tabs and “＋ New tab”.

## Gesture map
tap → click · double-tap → dblclick · long-press → right-click · long-press+drag → mouse drag ·
swipe → wheel (momentum) · pinch → zoom mirror only · two-finger pan while zoomed.
