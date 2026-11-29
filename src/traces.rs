//! Performance traces (Tracing domain) saved in DevTools-loadable JSON.
use crate::manager::Tab;
use anyhow::{Result, anyhow};
use chromiumoxide::cdp::browser_protocol::tracing::{EndParams, EventDataCollected, EventTracingComplete, StartParams, TraceConfig};
use futures::StreamExt;
use parking_lot::Mutex;
use serde_json::Value;
use std::{collections::HashMap, path::Path, sync::Arc, time::Duration};

struct Running {
    events: Arc<Mutex<Vec<Value>>>,
    task: tokio::task::JoinHandle<()>,
    done: Arc<tokio::sync::Notify>,
}

#[derive(Default)]
pub struct Traces(Mutex<HashMap<String, Running>>);

const DEFAULT_CATS: &str = "-*,devtools.timeline,disabled-by-default-devtools.timeline,disabled-by-default-devtools.timeline.frame,toplevel,blink.console,blink.user_timing,latencyInfo,disabled-by-default-devtools.timeline.stack,disabled-by-default-v8.cpu_profiler,v8.execute,loading";

impl Traces {
    pub async fn start(&self, tab: &Tab, cats: Option<String>) -> Result<()> {
        if self.0.lock().contains_key(&tab.id) {
            return Err(anyhow!("a trace is already running on this tab"));
        }
        let events = Arc::new(Mutex::new(Vec::new()));
        let done = Arc::new(tokio::sync::Notify::new());
        let mut data = tab.page.event_listener::<EventDataCollected>().await?;
        let mut complete = tab.page.event_listener::<EventTracingComplete>().await?;
        let (e2, d2) = (events.clone(), done.clone());
        let task = tokio::spawn(async move {
            loop {
                tokio::select! {
                    Some(ev) = data.next() => e2.lock().extend(ev.value.iter().cloned()),
                    Some(_) = complete.next() => { d2.notify_one(); break; }
                    else => break,
                }
            }
        });
        let mut cfg = TraceConfig::default();
        cfg.included_categories = Some(cats.unwrap_or_else(|| DEFAULT_CATS.into()).split(',').filter(|c| !c.starts_with('-')).map(String::from).collect());
        let mut p = StartParams::default();
        p.trace_config = Some(cfg);
        tab.page.execute(p).await?;
        self.0.lock().insert(tab.id.clone(), Running { events, task, done });
        Ok(())
    }

    pub async fn stop(&self, tab: &Tab, dir: &Path) -> Result<(String, usize)> {
        let r = self.0.lock().remove(&tab.id).ok_or_else(|| anyhow!("no trace running on this tab"))?;
        tab.page.execute(EndParams::default()).await?;
        let _ = tokio::time::timeout(Duration::from_secs(30), r.done.notified()).await;
        r.task.abort();
        let events = std::mem::take(&mut *r.events.lock());
        let n = events.len();
        let name = format!("trace-{}.json", crate::db::now_ms());
        std::fs::create_dir_all(dir)?;
        std::fs::write(dir.join(&name), serde_json::to_vec(&serde_json::json!({ "traceEvents": events }))?)?;
        Ok((name, n))
    }
}
