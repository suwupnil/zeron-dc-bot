use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use axum::extract::ws::{Message as WsMsg, WebSocket, WebSocketUpgrade};
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{Html, IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use futures::{SinkExt, StreamExt};
use tokio::net::TcpListener;
use tracing::{info, warn};

use crate::browser::engine::BrowserEngine;

const NOVNC_WRAPPER_HTML: &str = r#"<!doctype html>
<html lang="en">
  <head>
    <meta charset="UTF-8" />
    <meta name="viewport" content="width=device-width, initial-scale=1.0" />
    <title>Sidnorez Browser</title>
    <style>
      html, body, iframe {
        margin: 0;
        padding: 0;
        width: 100%;
        height: 100%;
        border: 0;
        overflow: hidden;
        background: #0f1115;
      }
    </style>
    <script>
      (function initDiscordIpc() {
        if (window.parent && window.parent !== window) {
          var params = new URLSearchParams(window.location.search);
          var frameId = params.get("frame_id") || "sidnorez-browser";
          var clientId = params.get("client_id") || (window.location.hostname.endsWith(".discordsays.com") ? window.location.hostname.split(".")[0] : "");
          try {
            window.parent.postMessage([0, { v: 1, encoding: "json", client_id: clientId, frame_id: frameId }], "*");
          } catch (_) {}
        }
      })();
    </script>
  </head>
  <body>
    <iframe
      id="vnc"
      allow="clipboard-read; clipboard-write"
    ></iframe>
    <script>
      (function () {
        var isDiscordProxy = window.location.hostname.endsWith(".discordsays.com");
        var prefix = isDiscordProxy ? "/preview/7692" : "";
        var wsPath = (isDiscordProxy ? "preview/7692/" : "") + "websockify";

        var vncParams = new URLSearchParams();
        vncParams.set("autoconnect", "true");
        vncParams.set("resize", "remote");
        vncParams.set("path", wsPath);

        document.getElementById("vnc").src = prefix + "/vnc.html?" + vncParams.toString();
      })();
    </script>
  </body>
</html>"#;

const NOVNC_MISSING_HTML: &str = r#"<!doctype html>
<html lang="en">
  <head><meta charset="UTF-8" /><title>Sidnorez Browser</title></head>
  <body style="margin:0;display:grid;place-items:center;height:100vh;background:#0f1115;color:#e5e7eb;font-family:system-ui,sans-serif;">
    <div style="text-align:center;max-width:460px;padding:24px;">
      <h2 style="margin:0 0 8px;">noVNC Not Installed</h2>
      <p style="margin:0;color:#9ca3af;">Install <code>tigervnc-standalone-server novnc websockify openbox</code> (or re-run <code>scripts/install.sh</code>) on the host VM to use <code>/browser</code>.</p>
    </div>
  </body>
</html>"#;

#[derive(Clone)]
struct BrowserUiState {
    engine: Arc<dyn BrowserEngine>,
    active_vnc_clients: Arc<AtomicUsize>,
    vnc_idle_task: Arc<tokio::sync::Mutex<Option<tokio::task::JoinHandle<()>>>>,
}

pub fn browser_router(engine: Arc<dyn BrowserEngine>) -> Router {
    let state = BrowserUiState {
        engine,
        active_vnc_clients: Arc::new(AtomicUsize::new(0)),
        vnc_idle_task: Arc::new(tokio::sync::Mutex::new(None)),
    };
    Router::new()
        .route("/", get(index_handler))
        .route("/websockify", get(websockify_ws_handler))
        .fallback(novnc_asset_fallback)
        .with_state(state)
}

pub async fn spawn_browser_ui_server(
    engine: Arc<dyn BrowserEngine>,
    ui_port: u16,
) -> std::io::Result<SocketAddr> {
    let addr = SocketAddr::from(([127, 0, 0, 1], ui_port));
    let listener = TcpListener::bind(addr).await?;
    let bound = listener.local_addr()?;
    let app = browser_router(engine);
    tokio::spawn(async move {
        info!("Browser Activity UI listening on http://{}", bound);
        if let Err(e) = axum::serve(listener, app).await {
            warn!("Browser Activity UI server exited: {}", e);
        }
    });
    Ok(bound)
}

async fn index_handler(State(state): State<BrowserUiState>) -> Html<&'static str> {
    if std::path::Path::new("/usr/share/novnc/vnc.html").is_file() {
        if let Some(handle) = state.vnc_idle_task.lock().await.take() {
            handle.abort();
        }
        let _ = state.engine.set_vnc_mode(true).await;
        Html(NOVNC_WRAPPER_HTML)
    } else {
        Html(NOVNC_MISSING_HTML)
    }
}

async fn websockify_ws_handler(
    State(state): State<BrowserUiState>,
    ws: WebSocketUpgrade,
) -> Response {
    ws.protocols(["binary"])
        .on_upgrade(move |socket| proxy_websockify(state, socket))
}

async fn proxy_websockify(state: BrowserUiState, client_ws: WebSocket) {
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    use tokio_tungstenite::tungstenite::Message as TMsg;

    if let Some(handle) = state.vnc_idle_task.lock().await.take() {
        handle.abort();
    }
    state.active_vnc_clients.fetch_add(1, Ordering::SeqCst);

    struct VncClientGuard {
        state: BrowserUiState,
    }
    impl Drop for VncClientGuard {
        fn drop(&mut self) {
            let prev = self.state.active_vnc_clients.fetch_sub(1, Ordering::SeqCst);
            if prev <= 1 {
                let state = self.state.clone();
                tokio::spawn(async move {
                    let mut guard = state.vnc_idle_task.lock().await;
                    if let Some(old) = guard.take() {
                        old.abort();
                    }
                    let idle_state = state.clone();
                    *guard = Some(tokio::spawn(async move {
                        tokio::time::sleep(Duration::from_secs(30)).await;
                        if idle_state.active_vnc_clients.load(Ordering::SeqCst) == 0 {
                            let _ = idle_state.engine.set_vnc_mode(false).await;
                        }
                    }));
                });
            }
        }
    }
    let _guard = VncClientGuard {
        state: state.clone(),
    };

    if let Err(e) = state.engine.set_vnc_mode(true).await {
        warn!("Failed to switch browser to VNC headful mode: {}", e);
    }

    let mut req = match "ws://127.0.0.1:7693/websockify".into_client_request() {
        Ok(r) => r,
        Err(e) => {
            warn!("Failed to build websockify request: {}", e);
            return;
        }
    };
    req.headers_mut().insert(
        "Sec-WebSocket-Protocol",
        axum::http::HeaderValue::from_static("binary"),
    );

    let (upstream_ws, _) = match tokio_tungstenite::connect_async(req).await {
        Ok(pair) => pair,
        Err(e) => {
            warn!("Failed to connect to local websockify on 127.0.0.1:7693: {}", e);
            return;
        }
    };

    let (mut up_tx, mut up_rx) = upstream_ws.split();
    let (mut cl_tx, mut cl_rx) = client_ws.split();

    let c2u = async {
        while let Some(Ok(msg)) = cl_rx.next().await {
            let tmsg = match msg {
                WsMsg::Binary(b) => TMsg::Binary(b.to_vec().into()),
                WsMsg::Text(t) => TMsg::Text(t.to_string().into()),
                WsMsg::Ping(p) => TMsg::Ping(p.to_vec().into()),
                WsMsg::Pong(p) => TMsg::Pong(p.to_vec().into()),
                WsMsg::Close(_) => {
                    let _ = up_tx.send(TMsg::Close(None)).await;
                    break;
                }
            };
            if up_tx.send(tmsg).await.is_err() {
                break;
            }
        }
    };

    let u2c = async {
        while let Some(Ok(msg)) = up_rx.next().await {
            let wmsg = match msg {
                TMsg::Binary(b) => WsMsg::Binary(b.to_vec().into()),
                TMsg::Text(t) => WsMsg::Text(t.to_string().into()),
                TMsg::Ping(p) => WsMsg::Ping(p.to_vec().into()),
                TMsg::Pong(p) => WsMsg::Pong(p.to_vec().into()),
                TMsg::Close(_) => {
                    let _ = cl_tx.send(WsMsg::Close(None)).await;
                    break;
                }
                _ => continue,
            };
            if cl_tx.send(wmsg).await.is_err() {
                break;
            }
        }
    };

    let watchdog_state = state.clone();
    let keep_browser_alive = async move {
        loop {
            tokio::time::sleep(Duration::from_secs(2)).await;
            if !watchdog_state.engine.health().await.running {
                let _ = watchdog_state.engine.start().await;
            }
        }
    };

    tokio::select! {
        _ = c2u => {},
        _ = u2c => {},
        _ = keep_browser_alive => {},
    }
}

async fn novnc_asset_fallback(
    State(state): State<BrowserUiState>,
    uri: axum::http::Uri,
) -> Response {
    let path_and_query = uri
        .path_and_query()
        .map(|pq| pq.as_str())
        .unwrap_or("/");
    let target = format!("http://127.0.0.1:7693{}", path_and_query);
    let client = reqwest::Client::new();
    let resp = match client.get(&target).send().await {
        Ok(r) => Ok(r),
        Err(_) if std::path::Path::new("/usr/share/novnc/vnc.html").is_file() => {
            let _ = state.engine.set_vnc_mode(true).await;
            client.get(&target).send().await
        }
        Err(e) => Err(e),
    };
    match resp {
        Ok(resp) => {
            let status = StatusCode::from_u16(resp.status().as_u16())
                .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
            let content_type = resp
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("application/octet-stream")
                .to_string();
            match resp.bytes().await {
                Ok(bytes) => (
                    status,
                    [(axum::http::header::CONTENT_TYPE, content_type)],
                    bytes,
                )
                    .into_response(),
                Err(e) => {
                    (StatusCode::BAD_GATEWAY, format!("Upstream read error: {e}")).into_response()
                }
            }
        }
        Err(_) => (StatusCode::NOT_FOUND, "Not Found").into_response(),
    }
}
