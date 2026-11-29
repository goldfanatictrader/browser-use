//! Per-tab instrumentation: console, network, dialogs, in-flight requests.
//! Bounded ring buffers keep memory flat no matter how long a tab lives.
use crate::manager::Bus;
use chromiumoxide::{
    Page,
    cdp::{
        browser_protocol::{
            network::{EventLoadingFailed, EventLoadingFinished, EventRequestWillBeSent, EventResponseReceived},
            page::{EventJavascriptDialogClosed, EventJavascriptDialogOpening},
        },
        js_protocol::runtime::{EventConsoleApiCalled, EventExceptionThrown},
    },
};
use futures::StreamExt;
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    sync::{
        Arc,
        atomic::{AtomicI64, Ordering},
    },
};
use tokio::{sync::Notify, task::JoinHandle};

const CONSOLE_MAX: usize = 500;
const NET_MAX: usize = 800;

#[derive(Default)]
pub struct TabLog {
    pub console: Mutex<VecDeque<Value>>,
    pub net: Mutex<VecDeque<Value>>,
    pub dialog: Mutex<Option<Value>>,
    pub dialog_notify: Notify,
    pub inflight: AtomicI64,
    pub last_net: AtomicI64,
    tasks: Mutex<Vec<JoinHandle<()>>>,
}

impl Drop for TabLog {
    fn drop(&mut self) {
        for t in self.tasks.lock().drain(..) {
            t.abort();
        }
    }
}

fn push(q: &Mutex<VecDeque<Value>>, v: Value, max: usize) {
    let mut q = q.lock();
    if q.len() >= max {
        q.pop_front();
    }
    q.push_back(v);
}

fn remote_to_string(o: &chromiumoxide::cdp::js_protocol::runtime::RemoteObject) -> String {
    if let Some(v) = &o.value {
        return match v {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        };
    }
    o.description.clone().or_else(|| o.unserializable_value.as_ref().map(|u| u.as_ref().to_string())).unwrap_or_default()
}

impl TabLog {
    pub async fn attach(page: &Page, tab_id: &str, bus: Bus) -> Arc<TabLog> {
        let log = Arc::new(TabLog::default());
        use chromiumoxide::cdp::browser_protocol::network::EnableParams as NetEnable;
        use chromiumoxide::cdp::js_protocol::runtime::EnableParams as RtEnable;
        let _ = page.execute(NetEnable::default()).await;
        let _ = page.execute(RtEnable::default()).await;
        let mut tasks = vec![];

        if let Ok(mut s) = page.event_listener::<EventConsoleApiCalled>().await {
            let l = Arc::downgrade(&log);
            tasks.push(tokio::spawn(async move {
                while let Some(e) = s.next().await {
                    let Some(l) = l.upgrade() else { break };
                    let text = e.args.iter().map(remote_to_string).collect::<Vec<_>>().join(" ");
                    let src = e.stack_trace.as_ref().and_then(|st| st.call_frames.first()).map(|f| format!("{}:{}", f.url, f.line_number + 1));
                    push(&l.console, json!({ "level": e.r#type.as_ref(), "text": text, "src": src, "ts": crate::db::now_ms() }), CONSOLE_MAX);
                }
            }));
        }
        if let Ok(mut s) = page.event_listener::<EventExceptionThrown>().await {
            let l = Arc::downgrade(&log);
            tasks.push(tokio::spawn(async move {
                while let Some(e) = s.next().await {
                    let Some(l) = l.upgrade() else { break };
                    let d = &e.exception_details;
                    let text = d.exception.as_ref().and_then(|x| x.description.clone()).unwrap_or_else(|| d.text.clone());
                    push(&l.console, json!({ "level": "exception", "text": text, "src": d.url, "ts": crate::db::now_ms() }), CONSOLE_MAX);
                }
            }));
        }
        if let Ok(mut s) = page.event_listener::<EventRequestWillBeSent>().await {
            let l = Arc::downgrade(&log);
            tasks.push(tokio::spawn(async move {
                while let Some(e) = s.next().await {
                    let Some(l) = l.upgrade() else { break };
                    l.inflight.fetch_add(1, Ordering::Relaxed);
                    l.last_net.store(crate::db::now_ms(), Ordering::Relaxed);
                    push(
                        &l.net,
                        json!({ "id": e.request_id.as_ref(), "method": e.request.method, "url": e.request.url,
                                "type": e.r#type.as_ref().map(|t| t.as_ref().to_string()), "status": null, "ts": crate::db::now_ms() }),
                        NET_MAX,
                    );
                }
            }));
        }
        if let Ok(mut s) = page.event_listener::<EventResponseReceived>().await {
            let l = Arc::downgrade(&log);
            tasks.push(tokio::spawn(async move {
                while let Some(e) = s.next().await {
                    let Some(l) = l.upgrade() else { break };
                    let id = e.request_id.as_ref();
                    let mut q = l.net.lock();
                    if let Some(r) = q.iter_mut().rev().find(|r| r["id"] == id) {
                        r["status"] = json!(e.response.status);
                        r["mime"] = json!(e.response.mime_type);
                    }
                }
            }));
        }
        if let Ok(mut s) = page.event_listener::<EventLoadingFinished>().await {
            let l = Arc::downgrade(&log);
            tasks.push(tokio::spawn(async move {
                while let Some(e) = s.next().await {
                    let Some(l) = l.upgrade() else { break };
                    let _ = l.inflight.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |v| Some((v - 1).max(0)));
                    l.last_net.store(crate::db::now_ms(), Ordering::Relaxed);
                    let id = e.request_id.as_ref();
                    if let Some(r) = l.net.lock().iter_mut().rev().find(|r| r["id"] == id) {
                        r["size"] = json!(e.encoded_data_length as i64);
                    }
                }
            }));
        }
        if let Ok(mut s) = page.event_listener::<EventLoadingFailed>().await {
            let l = Arc::downgrade(&log);
            tasks.push(tokio::spawn(async move {
                while let Some(e) = s.next().await {
                    let Some(l) = l.upgrade() else { break };
                    let _ = l.inflight.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |v| Some((v - 1).max(0)));
                    l.last_net.store(crate::db::now_ms(), Ordering::Relaxed);
                    let id = e.request_id.as_ref();
                    if let Some(r) = l.net.lock().iter_mut().rev().find(|r| r["id"] == id) {
                        r["failed"] = json!(e.error_text);
                    }
                }
            }));
        }
        if let Ok(mut s) = page.event_listener::<EventJavascriptDialogOpening>().await {
            let l = Arc::downgrade(&log);
            let bus = bus.clone();
            let tid = tab_id.to_string();
            tasks.push(tokio::spawn(async move {
                while let Some(e) = s.next().await {
                    let Some(l) = l.upgrade() else { break };
                    let d = json!({ "type": e.r#type.as_ref(), "message": e.message, "default": e.default_prompt, "url": e.url });
                    *l.dialog.lock() = Some(d.clone());
                    l.dialog_notify.notify_waiters();
                    bus.emit(json!({ "t": "dialog", "tab": tid, "dialog": d }));
                }
            }));
        }
        if let Ok(mut s) = page.event_listener::<EventJavascriptDialogClosed>().await {
            let l = Arc::downgrade(&log);
            let tid = tab_id.to_string();
            tasks.push(tokio::spawn(async move {
                while let Some(_e) = s.next().await {
                    let Some(l) = l.upgrade() else { break };
                    *l.dialog.lock() = None;
                    bus.emit(json!({ "t": "dialog", "tab": tid, "dialog": null }));
                }
            }));
        }
        *log.tasks.lock() = tasks;
        log
    }

    pub fn dialog(&self) -> Option<Value> {
        self.dialog.lock().clone()
    }

    /// True when no request has been in flight (or started/finished) for `quiet_ms`.
    pub fn network_idle(&self, quiet_ms: i64) -> bool {
        let quiet = crate::db::now_ms() - self.last_net.load(Ordering::Relaxed);
        (self.inflight.load(Ordering::Relaxed) <= 0 && quiet >= quiet_ms) || quiet >= quiet_ms * 4
    }
}
