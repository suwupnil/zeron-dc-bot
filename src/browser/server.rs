use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use axum::extract::ws::{Message as WsMsg, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{Html, IntoResponse, Json, Response};
use axum::routing::{delete, get, post};
use axum::Router;
use futures::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::net::TcpListener;
use tracing::{info, warn};

use crate::browser::engine::{
    BrowserEngine, KeyEventPayload, MouseEventPayload, ScrollEventPayload,
};

const BROWSER_UI_HTML: &str = include_str!("steel-ui/dist/index.html");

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

#[derive(Clone)]
struct BrowserUiState {
    engine: Arc<dyn BrowserEngine>,
    active_vnc_clients: Arc<AtomicUsize>,
    vnc_idle_task: Arc<tokio::sync::Mutex<Option<tokio::task::JoinHandle<()>>>>,
}

#[derive(Debug, Deserialize)]
struct NewTabReq {
    url: Option<String>,
}

#[derive(Debug, Deserialize)]
struct NavigateReq {
    tab_id: Option<String>,
    url: String,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type")]
enum WsClientEvent {
    #[serde(rename = "select_tab")]
    SelectTab { tab_id: String },
    #[serde(rename = "mouse")]
    Mouse {
        tab_id: Option<String>,
        kind: String,
        x: f64,
        y: f64,
        #[serde(default = "default_btn")]
        button: String,
        #[serde(default = "default_clicks")]
        click_count: i64,
        #[serde(default)]
        modifiers: i64,
    },
    #[serde(rename = "wheel")]
    Wheel {
        tab_id: Option<String>,
        x: f64,
        y: f64,
        delta_x: f64,
        delta_y: f64,
    },
    #[serde(rename = "key")]
    Key {
        tab_id: Option<String>,
        kind: String,
        #[serde(default)]
        key: String,
        #[serde(default)]
        code: String,
        text: Option<String>,
        windows_virtual_key_code: Option<i64>,
        #[serde(default)]
        modifiers: i64,
    },
}

fn default_btn() -> String {
    "left".to_string()
}

fn default_clicks() -> i64 {
    1
}

pub fn browser_router(engine: Arc<dyn BrowserEngine>) -> Router {
    let state = BrowserUiState {
        engine,
        active_vnc_clients: Arc::new(AtomicUsize::new(0)),
        vnc_idle_task: Arc::new(tokio::sync::Mutex::new(None)),
    };
    Router::new()
        .route("/", get(index_handler))
        .route("/api/tabs", get(list_tabs_handler).post(new_tab_handler))
        .route("/api/tabs/{id}", delete(close_tab_handler))
        .route("/api/tabs/{id}/select", post(select_tab_handler))
        .route("/api/navigate", post(navigate_handler))
        .route("/api/nav/{action}", post(nav_action_handler))
        .route("/browser-ws", get(ws_handler))
        .route("/ws", get(ws_handler))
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
        Html(BROWSER_UI_HTML)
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
                Err(e) => (StatusCode::BAD_GATEWAY, format!("Upstream read error: {e}")).into_response(),
            }
        }
        Err(_) => (StatusCode::NOT_FOUND, "Not Found").into_response(),
    }
}

async fn resolve_active_tab(
    engine: &dyn BrowserEngine,
    requested: Option<&str>,
) -> Result<String, String> {
    if let Some(id) = requested.map(str::trim).filter(|s| !s.is_empty()) {
        return Ok(id.to_string());
    }
    let health = engine.health().await;
    if let Some(id) = health.active_tab_id {
        return Ok(id);
    }
    let tabs = engine.list_tabs().await.map_err(|e| e.to_string())?;
    tabs.first()
        .map(|t| t.id.clone())
        .ok_or_else(|| "No open browser tabs".to_string())
}

async fn list_tabs_handler(State(state): State<BrowserUiState>) -> Response {
    match state.engine.list_tabs().await {
        Ok(tabs) => {
            let mut status = state.engine.health().await;
            if status.active_tab_id.is_none() {
                if let Some(first) = tabs.first() {
                    let _ = state.engine.select_tab(&first.id).await;
                    status.active_tab_id = Some(first.id.clone());
                }
            }
            Json(json!({
                "tabs": tabs,
                "active_tab_id": status.active_tab_id,
                "status": status,
            }))
            .into_response()
        }
        Err(e) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

async fn new_tab_handler(
    State(state): State<BrowserUiState>,
    Json(body): Json<NewTabReq>,
) -> Response {
    match state.engine.new_tab(body.url.as_deref()).await {
        Ok(tab) => Json(tab).into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

async fn close_tab_handler(
    State(state): State<BrowserUiState>,
    Path(id): Path<String>,
) -> Response {
    match state.engine.close_tab(&id).await {
        Ok(()) => Json(json!({ "closed": id })).into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

async fn select_tab_handler(
    State(state): State<BrowserUiState>,
    Path(id): Path<String>,
) -> Response {
    match state.engine.select_tab(&id).await {
        Ok(()) => Json(json!({ "active_tab_id": id })).into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

async fn navigate_handler(
    State(state): State<BrowserUiState>,
    Json(body): Json<NavigateReq>,
) -> Response {
    let tab_id = match resolve_active_tab(state.engine.as_ref(), body.tab_id.as_deref()).await {
        Ok(id) => id,
        Err(e) => {
            return (StatusCode::BAD_REQUEST, Json(json!({ "error": e }))).into_response();
        }
    };
    match state.engine.navigate(&tab_id, &body.url).await {
        Ok(()) => Json(json!({ "ok": true, "tab_id": tab_id })).into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

async fn nav_action_handler(
    State(state): State<BrowserUiState>,
    Path(action): Path<String>,
) -> Response {
    let tab_id = match resolve_active_tab(state.engine.as_ref(), None).await {
        Ok(id) => id,
        Err(e) => {
            return (StatusCode::BAD_REQUEST, Json(json!({ "error": e }))).into_response();
        }
    };
    let res = match action.as_str() {
        "back" => state.engine.go_back(&tab_id).await,
        "forward" => state.engine.go_forward(&tab_id).await,
        "reload" => state.engine.reload(&tab_id).await,
        _ => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": "Unsupported nav action" })),
            )
                .into_response();
        }
    };
    match res {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

async fn ws_handler(State(state): State<BrowserUiState>, ws: WebSocketUpgrade) -> Response {
    ws.on_upgrade(move |socket| handle_browser_ws(socket, state.engine))
}

async fn handle_browser_ws(socket: WebSocket, engine: Arc<dyn BrowserEngine>) {
    // Subscribe BEFORE triggering select_tab/capture_frame so no initial frame is missed.
    let mut frame_rx = engine.subscribe_frames();
    let mut initial_frame = None;

    if let Ok(tabs) = engine.list_tabs().await {
        let active = engine.health().await.active_tab_id;
        let target_id = active
            .filter(|id| tabs.iter().any(|t| &t.id == id))
            .or_else(|| tabs.first().map(|t| t.id.clone()));
        if let Some(tid) = target_id {
            let _ = engine.select_tab(&tid).await;
            initial_frame = engine.capture_frame(&tid).await.ok().flatten();
        }
    }

    let (mut ws_tx, mut ws_rx) = socket.split();

    let send_task = tokio::spawn(async move {
        if let Some(frame) = initial_frame {
            let msg: Value = json!({
                "type": "frame",
                "tab_id": frame.tab_id,
                "data": frame.data,
                "width": frame.width,
                "height": frame.height,
            });
            if ws_tx
                .send(WsMsg::Text(msg.to_string().into()))
                .await
                .is_err()
            {
                return;
            }
        }
        loop {
            match frame_rx.recv().await {
                Ok(frame) => {
                    let msg: Value = json!({
                        "type": "frame",
                        "tab_id": frame.tab_id,
                        "data": frame.data,
                        "width": frame.width,
                        "height": frame.height,
                    });
                    if ws_tx
                        .send(WsMsg::Text(msg.to_string().into()))
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(_) => break,
            }
        }
    });

    let recv_task = tokio::spawn(async move {
        while let Some(Ok(msg)) = ws_rx.next().await {
            let WsMsg::Text(txt) = msg else { continue };
            let Ok(ev) = serde_json::from_str::<WsClientEvent>(&txt) else {
                continue;
            };
            match ev {
                WsClientEvent::SelectTab { tab_id } => {
                    let _ = engine.select_tab(&tab_id).await;
                }
                WsClientEvent::Mouse {
                    tab_id,
                    kind,
                    x,
                    y,
                    button,
                    click_count,
                    modifiers,
                } => {
                    if let Ok(tid) = resolve_active_tab(engine.as_ref(), tab_id.as_deref()).await {
                        let _ = engine
                            .dispatch_mouse(
                                &tid,
                                MouseEventPayload {
                                    kind,
                                    x,
                                    y,
                                    button,
                                    click_count,
                                    modifiers,
                                },
                            )
                            .await;
                    }
                }
                WsClientEvent::Wheel {
                    tab_id,
                    x,
                    y,
                    delta_x,
                    delta_y,
                } => {
                    if let Ok(tid) = resolve_active_tab(engine.as_ref(), tab_id.as_deref()).await {
                        let _ = engine
                            .dispatch_scroll(
                                &tid,
                                ScrollEventPayload {
                                    x,
                                    y,
                                    delta_x,
                                    delta_y,
                                },
                            )
                            .await;
                    }
                }
                WsClientEvent::Key {
                    tab_id,
                    kind,
                    key,
                    code,
                    text,
                    windows_virtual_key_code,
                    modifiers,
                } => {
                    if let Ok(tid) = resolve_active_tab(engine.as_ref(), tab_id.as_deref()).await {
                        let _ = engine
                            .dispatch_key(
                                &tid,
                                KeyEventPayload {
                                    kind,
                                    key,
                                    code,
                                    text,
                                    windows_virtual_key_code,
                                    modifiers,
                                },
                            )
                            .await;
                    }
                }
            }
        }
    });

    tokio::select! {
        _ = send_task => {},
        _ = recv_task => {},
    }
}
