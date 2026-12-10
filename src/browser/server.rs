use std::net::SocketAddr;
use std::sync::Arc;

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

#[derive(Clone)]
struct BrowserUiState {
    engine: Arc<dyn BrowserEngine>,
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
    let state = BrowserUiState { engine };
    Router::new()
        .route("/", get(index_handler))
        .route("/api/tabs", get(list_tabs_handler).post(new_tab_handler))
        .route("/api/tabs/{id}", delete(close_tab_handler))
        .route("/api/tabs/{id}/select", post(select_tab_handler))
        .route("/api/navigate", post(navigate_handler))
        .route("/api/nav/{action}", post(nav_action_handler))
        .route("/browser-ws", get(ws_handler))
        .route("/ws", get(ws_handler))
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

async fn index_handler() -> Html<&'static str> {
    Html(BROWSER_UI_HTML)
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
