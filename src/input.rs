//! CDP input helpers shared by the agent tools and the human mirror.
use anyhow::{Result, anyhow};
use chromiumoxide::Page;
use chromiumoxide::cdp::browser_protocol::input::{
    DispatchKeyEventParams, DispatchKeyEventType, DispatchMouseEventParams, DispatchMouseEventType, InsertTextParams,
    MouseButton,
};

pub fn button(s: &str) -> MouseButton {
    match s {
        "right" => MouseButton::Right,
        "middle" => MouseButton::Middle,
        "none" => MouseButton::None,
        _ => MouseButton::Left,
    }
}

#[allow(clippy::too_many_arguments)]
pub async fn mouse(
    page: &Page,
    kind: DispatchMouseEventType,
    x: f64,
    y: f64,
    btn: MouseButton,
    buttons: i64,
    click_count: i64,
    delta: (f64, f64),
    modifiers: i64,
) -> Result<()> {
    let mut b = DispatchMouseEventParams::builder()
        .r#type(kind.clone())
        .x(x)
        .y(y)
        .modifiers(modifiers)
        .button(btn)
        .buttons(buttons)
        .click_count(click_count);
    if matches!(kind, DispatchMouseEventType::MouseWheel) {
        b = b.delta_x(delta.0).delta_y(delta.1);
    }
    page.execute(b.build().map_err(|e| anyhow!(e))?).await?;
    Ok(())
}

pub async fn click(page: &Page, x: f64, y: f64, btn: &str, count: i64) -> Result<()> {
    let b = button(btn);
    let mask = match b {
        MouseButton::Right => 2,
        MouseButton::Middle => 4,
        _ => 1,
    };
    mouse(page, DispatchMouseEventType::MouseMoved, x, y, MouseButton::None, 0, 0, (0., 0.), 0).await?;
    for c in 1..=count {
        mouse(page, DispatchMouseEventType::MousePressed, x, y, b.clone(), mask, c, (0., 0.), 0).await?;
        mouse(page, DispatchMouseEventType::MouseReleased, x, y, b.clone(), 0, c, (0., 0.), 0).await?;
    }
    Ok(())
}

pub async fn insert_text(page: &Page, text: &str) -> Result<()> {
    page.execute(InsertTextParams::new(text)).await?;
    Ok(())
}

pub struct KeyDef {
    pub key: String,
    pub code: String,
    pub key_code: i64,
    pub text: Option<String>,
}

pub fn key_def(name: &str) -> KeyDef {
    let named = |k: &str, c: &str, kc: i64, t: Option<&str>| KeyDef {
        key: k.into(),
        code: c.into(),
        key_code: kc,
        text: t.map(String::from),
    };
    match name {
        "Enter" | "Return" => named("Enter", "Enter", 13, Some("\r")),
        "Tab" => named("Tab", "Tab", 9, None),
        "Escape" | "Esc" => named("Escape", "Escape", 27, None),
        "Backspace" => named("Backspace", "Backspace", 8, None),
        "Delete" => named("Delete", "Delete", 46, None),
        "ArrowUp" | "Up" => named("ArrowUp", "ArrowUp", 38, None),
        "ArrowDown" | "Down" => named("ArrowDown", "ArrowDown", 40, None),
        "ArrowLeft" | "Left" => named("ArrowLeft", "ArrowLeft", 37, None),
        "ArrowRight" | "Right" => named("ArrowRight", "ArrowRight", 39, None),
        "Home" => named("Home", "Home", 36, None),
        "End" => named("End", "End", 35, None),
        "PageUp" => named("PageUp", "PageUp", 33, None),
        "PageDown" => named("PageDown", "PageDown", 34, None),
        "Space" | " " => named(" ", "Space", 32, Some(" ")),
        "Shift" => named("Shift", "ShiftLeft", 16, None),
        "Control" => named("Control", "ControlLeft", 17, None),
        "Alt" => named("Alt", "AltLeft", 18, None),
        "Meta" => named("Meta", "MetaLeft", 91, None),
        s if s.starts_with('F') && s.len() <= 3 && s[1..].parse::<i64>().is_ok() => {
            let n: i64 = s[1..].parse().unwrap();
            named(s, s, 111 + n, None)
        }
        s => {
            let ch = s.chars().next().unwrap_or(' ');
            let up = ch.to_ascii_uppercase();
            let code = if ch.is_ascii_alphabetic() {
                format!("Key{up}")
            } else if ch.is_ascii_digit() {
                format!("Digit{ch}")
            } else {
                String::new()
            };
            let kc = if ch.is_ascii_alphanumeric() { up as i64 } else { 0 };
            KeyDef { key: s.into(), code, key_code: kc, text: Some(s.into()) }
        }
    }
}

/// Dispatch a key down/up pair. `combo` like "Enter", "Control+A", "Shift+Tab".
pub async fn press_combo(page: &Page, combo: &str) -> Result<()> {
    let parts: Vec<&str> = combo.split('+').collect();
    let (mods, key) = parts.split_at(parts.len() - 1);
    let mut m = 0;
    for x in mods {
        m |= match x.to_ascii_lowercase().as_str() {
            "alt" | "option" => 1,
            "ctrl" | "control" => 2,
            "meta" | "cmd" | "command" => 4,
            "shift" => 8,
            _ => 0,
        };
    }
    let d = key_def(key[0]);
    key_event(page, true, &d, m).await?;
    key_event(page, false, &d, m).await
}

pub async fn key_event(page: &Page, down: bool, d: &KeyDef, modifiers: i64) -> Result<()> {
    let text = if modifiers & (2 | 4) != 0 { None } else { d.text.clone() };
    let kind = if !down {
        DispatchKeyEventType::KeyUp
    } else if text.is_some() {
        DispatchKeyEventType::KeyDown
    } else {
        DispatchKeyEventType::RawKeyDown
    };
    let mut b = DispatchKeyEventParams::builder()
        .r#type(kind)
        .key(d.key.clone())
        .windows_virtual_key_code(d.key_code)
        .native_virtual_key_code(d.key_code)
        .modifiers(modifiers);
    if !d.code.is_empty() {
        b = b.code(d.code.clone());
    }
    if down && let Some(t) = text {
        b = b.text(t.clone()).unmodified_text(t);
    }
    page.execute(b.build().map_err(|e| anyhow!(e))?).await?;
    Ok(())
}

/// Drag a→b. Uses CDP drag interception so real HTML5 drag-and-drop works; falls back to a
/// plain mouse drag (sliders, canvas, sortable lists built on mouse events).
pub async fn drag(page: &Page, a: (f64, f64), b: (f64, f64)) -> Result<()> {
    use chromiumoxide::cdp::browser_protocol::input::{
        DispatchDragEventParams, DispatchDragEventType, EventDragIntercepted, SetInterceptDragsParams,
    };
    use futures::StreamExt;
    let mut intercepted = page.event_listener::<EventDragIntercepted>().await?;
    page.execute(SetInterceptDragsParams::new(true)).await?;
    mouse(page, DispatchMouseEventType::MouseMoved, a.0, a.1, MouseButton::None, 0, 0, (0., 0.), 0).await?;
    mouse(page, DispatchMouseEventType::MousePressed, a.0, a.1, MouseButton::Left, 1, 1, (0., 0.), 0).await?;
    let steps = 12;
    let mut data = None;
    for i in 1..=steps {
        let t = i as f64 / steps as f64;
        let (x, y) = (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t);
        mouse(page, DispatchMouseEventType::MouseMoved, x, y, MouseButton::Left, 1, 0, (0., 0.), 0).await?;
        if data.is_none()
            && let Ok(Some(ev)) = tokio::time::timeout(std::time::Duration::from_millis(15), intercepted.next()).await
        {
            data = Some(ev.data.clone());
        }
    }
    page.execute(SetInterceptDragsParams::new(false)).await?;
    if let Some(d) = data {
        for kind in [DispatchDragEventType::DragEnter, DispatchDragEventType::DragOver, DispatchDragEventType::Drop] {
            let p = DispatchDragEventParams::builder().r#type(kind).x(b.0).y(b.1).data(d.clone()).build().map_err(|e| anyhow!(e))?;
            page.execute(p).await?;
        }
    }
    mouse(page, DispatchMouseEventType::MouseReleased, b.0, b.1, MouseButton::Left, 0, 1, (0., 0.), 0).await?;
    Ok(())
}
