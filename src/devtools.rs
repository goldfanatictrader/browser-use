//! Full Chrome DevTools in the mirror: proxies Chrome's bundled DevTools frontend and the
//! per-tab CDP websocket through the mirror's (authenticated) port — works locally,
//! on a VPS and through the Cloudflare tunnel.
use crate::{App, mirror::authorized};
use axum::{
    Router,
    body::Body,
    extract::{
        Path, Query, State,
        ws::{Message as AxMsg, WebSocket, WebSocketUpgrade},
    },
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use futures::{SinkExt, StreamExt};
use std::{collections::HashMap, sync::Arc};
use tokio_tungstenite::tungstenite::Message as TMsg;

pub fn router(app: Arc<App>) -> Router {
    Router::new()
        .route("/devtools/{*path}", get(frontend))
        .route("/dtws/{tab}", get(ws))
        .with_state(app)
}

async fn frontend(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    Path(path): Path<String>,
) -> Response {
    if !authorized(&app, &headers, &q) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let Some(inst) = app.mgr.any_instance().await else {
        return (StatusCode::SERVICE_UNAVAILABLE, "no Chrome running yet").into_response();
    };
    let url = format!("http://{}/devtools/{}", inst.devtools, path);
    let r = match reqwest::Client::new().get(&url).send().await {
        Ok(r) => r,
        Err(e) => return (StatusCode::BAD_GATEWAY, e.to_string()).into_response(),
    };
    let status = StatusCode::from_u16(r.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
    let ct = r.headers().get(reqwest::header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).map(String::from);
    let body = r.bytes().await.unwrap_or_default();
    let mut resp = Response::builder()
        .status(status)
        .header(header::CACHE_CONTROL, "public, max-age=86400");
    if let Some(ct) = ct {
        resp = resp.header(header::CONTENT_TYPE, ct);
    }
    resp.body(Body::from(body)).unwrap().into_response()
}

async fn ws(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    Path(tab): Path<String>,
    up: WebSocketUpgrade,
) -> Response {
    if !authorized(&app, &headers, &q) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let Some(s) = app.mgr.session_of_tab(&tab) else {
        return (StatusCode::NOT_FOUND, "no such tab").into_response();
    };
    let target = format!("ws://{}/devtools/page/{}", s.instance.devtools, tab);
    up.max_message_size(256 << 20).on_upgrade(move |sock| async move {
        if let Err(e) = pump(sock, &target).await {
            tracing::debug!("devtools proxy closed: {e:#}");
        }
    })
}

async fn pump(client: WebSocket, target: &str) -> anyhow::Result<()> {
    let mut cfg = tokio_tungstenite::tungstenite::protocol::WebSocketConfig::default();
    cfg.max_message_size = Some(256 << 20);
    cfg.max_frame_size = Some(256 << 20);
    let (upstream, _) = tokio_tungstenite::connect_async_with_config(target, Some(cfg), false).await?;
    let (mut up_tx, mut up_rx) = upstream.split();
    let (mut cl_tx, mut cl_rx) = client.split();
    let a = async {
        while let Some(m) = cl_rx.next().await {
            let m = match m? {
                AxMsg::Text(t) => TMsg::Text(t.as_str().into()),
                AxMsg::Binary(b) => TMsg::Binary(b),
                AxMsg::Close(_) => break,
                _ => continue,
            };
            up_tx.send(m).await?;
        }
        anyhow::Ok(())
    };
    let b = async {
        while let Some(m) = up_rx.next().await {
            let m = match m? {
                TMsg::Text(t) => AxMsg::Text(t.as_str().into()),
                TMsg::Binary(b) => AxMsg::Binary(b),
                TMsg::Close(_) => break,
                _ => continue,
            };
            cl_tx.send(m).await?;
        }
        anyhow::Ok(())
    };
    tokio::select! { r = a => r?, r = b => r? }
    Ok(())
}
