//! Seamless takeover gate. Any human input flips a session to Human control
//! instantly; agent tool calls wait; control returns after the human goes idle.
use parking_lot::Mutex;
use std::time::{Duration, Instant};
use tokio::sync::Notify;

#[derive(Default)]
struct Inner {
    human: bool,
    since: Option<Instant>,
    last: Option<Instant>,
    clicks: u32,
    chars: u32,
    keys: u32,
    scrolls: u32,
    navs: Vec<String>,
    takeover_id: Option<i64>,
    pending_note: Option<String>,
}

#[derive(Default)]
pub struct Control {
    inner: Mutex<Inner>,
    notify: Notify,
}

pub enum Touch {
    Click,
    Chars(u32),
    Key,
    Scroll,
    Move,
    Nav(String),
}

impl Control {
    pub fn is_human(&self) -> bool {
        self.inner.lock().human
    }

    /// Register human input. Returns true if this input just took control.
    pub fn touch(&self, t: Touch) -> bool {
        let mut i = self.inner.lock();
        let now = Instant::now();
        let took = !i.human;
        if took {
            i.human = true;
            i.since = Some(now);
            i.clicks = 0;
            i.chars = 0;
            i.keys = 0;
            i.scrolls = 0;
            i.navs.clear();
        }
        i.last = Some(now);
        match t {
            Touch::Click => i.clicks += 1,
            Touch::Chars(n) => i.chars += n,
            Touch::Key => i.keys += 1,
            Touch::Scroll => i.scrolls += 1,
            Touch::Move => {}
            Touch::Nav(u) => i.navs.push(u),
        }
        took
    }

    pub fn set_takeover_id(&self, id: i64) {
        self.inner.lock().takeover_id = Some(id);
    }

    /// If the human has been idle long enough (or `force`), hand control back.
    /// Returns (takeover_id, summary) when a release happened.
    pub fn maybe_release(&self, idle: Duration, force: bool, url: Option<String>) -> Option<(Option<i64>, String)> {
        let mut i = self.inner.lock();
        if !i.human {
            return None;
        }
        let idle_for = i.last.map(|l| l.elapsed()).unwrap_or_default();
        if !force && idle_for < idle {
            return None;
        }
        let dur = i.since.map(|s| s.elapsed().as_secs_f32()).unwrap_or(0.0);
        let mut parts = vec![];
        if i.clicks > 0 {
            parts.push(format!("{} click(s)", i.clicks));
        }
        if i.chars > 0 {
            parts.push(format!("typed {} char(s)", i.chars));
        }
        if i.keys > 0 {
            parts.push(format!("{} key press(es)", i.keys));
        }
        if i.scrolls > 0 {
            parts.push("scrolled".into());
        }
        if !i.navs.is_empty() {
            parts.push(format!("navigated to {}", i.navs.join(" → ")));
        }
        let what = if parts.is_empty() { "no input".to_string() } else { parts.join(", ") };
        let mut summary = format!("Human took control for {dur:.0}s ({what}).");
        if let Some(u) = url {
            summary.push_str(&format!(" Page is now: {u}."));
        }
        i.pending_note = Some(format!(
            "[human] {summary} The page may have changed — take a fresh snapshot before acting on old refs."
        ));
        i.human = false;
        let id = i.takeover_id.take();
        drop(i);
        self.notify.notify_waiters();
        Some((id, summary))
    }

    pub fn take_note(&self) -> Option<String> {
        self.inner.lock().pending_note.take()
    }

    /// Wait until the agent holds control. Err if the human keeps it past `max`.
    pub async fn wait_agent(&self, max: Duration) -> Result<bool, ()> {
        let deadline = Instant::now() + max;
        let mut waited = false;
        loop {
            let fut = self.notify.notified();
            tokio::pin!(fut);
            fut.as_mut().enable();
            if !self.inner.lock().human {
                return Ok(waited);
            }
            waited = true;
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(());
            }
            let _ = tokio::time::timeout(left.min(Duration::from_millis(500)), fut).await;
        }
    }
}
