use axum::body::Body;
use axum::extract::ws::{Message as AxumWsMsg, WebSocket, WebSocketUpgrade};
use axum::extract::{FromRequestParts, Path, Request};
use axum::http::{HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use futures::{SinkExt, StreamExt};
use tokio_tungstenite::tungstenite::Message as TungWsMsg;

pub async fn preview_root_handler(Path(port): Path<u16>, req: Request) -> Response {
    proxy_to_localhost(port, "", req).await
}

pub async fn preview_path_handler(
    Path((port, subpath)): Path<(u16, String)>,
    req: Request,
) -> Response {
    proxy_to_localhost(port, &subpath, req).await
}

async fn proxy_to_localhost(port: u16, subpath: &str, req: Request) -> Response {
    if port < 1024 {
        return (
            StatusCode::BAD_REQUEST,
            format!("Preview port {} must be between 1024 and 65535", port),
        )
            .into_response();
    }

    let clean_sub = subpath.trim_start_matches('/');
    let query = req
        .uri()
        .query()
        .map(|q| format!("?{}", q))
        .unwrap_or_default();

    let is_ws = req
        .headers()
        .get(axum::http::header::UPGRADE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.eq_ignore_ascii_case("websocket"));

    if is_ws {
        let (mut parts, _body) = req.into_parts();
        match WebSocketUpgrade::from_request_parts(&mut parts, &()).await {
            Ok(ws_upgrade) => {
                let ws_target = if clean_sub.is_empty() {
                    format!("ws://127.0.0.1:{}/{}", port, query)
                } else {
                    format!("ws://127.0.0.1:{}/{}{}", port, clean_sub, query)
                };
                return ws_upgrade.on_upgrade(move |socket| bridge_ws(socket, ws_target));
            }
            Err(err) => return err.into_response(),
        }
    }

    let target_url = if clean_sub.is_empty() {
        format!("http://127.0.0.1:{}/{}", port, query)
    } else {
        format!("http://127.0.0.1:{}/{}{}", port, clean_sub, query)
    };

    let method = req.method().clone();
    let incoming_headers = req.headers().clone();
    let body_bytes = match axum::body::to_bytes(req.into_body(), 16 * 1024 * 1024).await {
        Ok(b) => b,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                format!("Failed to read request body: {}", e),
            )
                .into_response();
        }
    };

    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());

    let req_method = match reqwest::Method::from_bytes(method.as_str().as_bytes()) {
        Ok(m) => m,
        Err(_) => return (StatusCode::BAD_REQUEST, "Unsupported HTTP method").into_response(),
    };

    let mut builder = client.request(req_method, &target_url);
    for (name, val) in incoming_headers.iter() {
        let lower = name.as_str().to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "host"
                | "authorization"
                | "connection"
                | "content-length"
                | "accept-encoding"
                | "cf-connecting-ip"
                | "cf-ray"
        ) {
            continue;
        }
        if let Ok(v) = val.to_str() {
            builder = builder.header(name.as_str(), v);
        }
    }
    if !body_bytes.is_empty() {
        builder = builder.body(body_bytes.to_vec());
    }

    let upstream = match builder.send().await {
        Ok(r) => r,
        Err(first_err) if first_err.is_connect() => {
            // Fallback to IPv6 loopback [::1] for Node/Vite servers that bind only ::1
            let ipv6_url = if clean_sub.is_empty() {
                format!("http://[::1]:{}/{}", port, query)
            } else {
                format!("http://[::1]:{}/{}{}", port, clean_sub, query)
            };
            let mut retry = client.request(
                reqwest::Method::from_bytes(method.as_str().as_bytes())
                    .unwrap_or(reqwest::Method::GET),
                &ipv6_url,
            );
            for (name, val) in incoming_headers.iter() {
                let lower = name.as_str().to_ascii_lowercase();
                if matches!(
                    lower.as_str(),
                    "host"
                        | "authorization"
                        | "connection"
                        | "content-length"
                        | "accept-encoding"
                        | "cf-connecting-ip"
                        | "cf-ray"
                ) {
                    continue;
                }
                if let Ok(v) = val.to_str() {
                    retry = retry.header(name.as_str(), v);
                }
            }
            if !body_bytes.is_empty() {
                retry = retry.body(body_bytes.to_vec());
            }
            match retry.send().await {
                Ok(r) => r,
                Err(_) => {
                    return (
                        StatusCode::BAD_GATEWAY,
                        format!(
                            "Failed to reach localhost:{} ({}). Is your local web server running?",
                            port, first_err
                        ),
                    )
                        .into_response();
                }
            }
        }
        Err(e) => {
            return (
                StatusCode::BAD_GATEWAY,
                format!(
                    "Failed to reach localhost:{} ({}). Is your local web server running?",
                    port, e
                ),
            )
                .into_response();
        }
    };

    let status =
        StatusCode::from_u16(upstream.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
    let mut response_builder = Response::builder().status(status);
    for (name, val) in upstream.headers().iter() {
        let lower = name.as_str().to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "transfer-encoding"
                | "connection"
                | "x-frame-options"
                | "content-security-policy"
                | "content-length"
        ) {
            continue;
        }
        if let (Ok(hn), Ok(hv)) = (
            HeaderName::from_bytes(name.as_str().as_bytes()),
            HeaderValue::from_bytes(val.as_bytes()),
        ) {
            response_builder = response_builder.header(hn, hv);
        }
    }

    let resp_bytes = match upstream.bytes().await {
        Ok(b) => b,
        Err(e) => {
            return (
                StatusCode::BAD_GATEWAY,
                format!("Failed reading localhost:{} response body: {}", port, e),
            )
                .into_response();
        }
    };

    response_builder
        .body(Body::from(resp_bytes))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

async fn bridge_ws(client_ws: WebSocket, target_url: String) {
    let Ok((upstream_ws, _)) = tokio_tungstenite::connect_async(&target_url).await else {
        return;
    };

    let (mut client_tx, mut client_rx) = client_ws.split();
    let (mut upstream_tx, mut upstream_rx) = upstream_ws.split();

    let client_to_upstream = async {
        while let Some(Ok(msg)) = client_rx.next().await {
            let mapped = match msg {
                AxumWsMsg::Text(t) => TungWsMsg::Text(t.to_string().into()),
                AxumWsMsg::Binary(b) => TungWsMsg::Binary(b),
                AxumWsMsg::Ping(p) => TungWsMsg::Ping(p),
                AxumWsMsg::Pong(p) => TungWsMsg::Pong(p),
                AxumWsMsg::Close(_) => {
                    let _ = upstream_tx.send(TungWsMsg::Close(None)).await;
                    break;
                }
            };
            if upstream_tx.send(mapped).await.is_err() {
                break;
            }
        }
    };

    let upstream_to_client = async {
        while let Some(Ok(msg)) = upstream_rx.next().await {
            let mapped = match msg {
                TungWsMsg::Text(t) => AxumWsMsg::Text(t.to_string().into()),
                TungWsMsg::Binary(b) => AxumWsMsg::Binary(b),
                TungWsMsg::Ping(p) => AxumWsMsg::Ping(p),
                TungWsMsg::Pong(p) => AxumWsMsg::Pong(p),
                TungWsMsg::Close(_) => {
                    let _ = client_tx.send(AxumWsMsg::Close(None)).await;
                    break;
                }
                TungWsMsg::Frame(_) => continue,
            };
            if client_tx.send(mapped).await.is_err() {
                break;
            }
        }
    };

    tokio::select! {
        _ = client_to_upstream => {}
        _ = upstream_to_client => {}
    }
}
