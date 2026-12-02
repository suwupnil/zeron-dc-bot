pub mod server;
pub mod types;

pub use server::DiscordControlServer;

use std::sync::Arc;

use axum::extract::{Request, State};
use axum::http::{header, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};
use serde_json::json;
use serenity::http::Http;

use crate::bridge::InteractionBridge;
use crate::db::DbStore;

/// Build an `axum::Router` mounting the `rmcp` `StreamableHttpService` at `/mcp`
/// protected by `Authorization: Bearer <auth_token>` middleware.
pub fn mcp_router(
    http: Arc<Http>,
    bridge: InteractionBridge,
    db: DbStore,
    auth_token: impl Into<String>,
) -> Router {
    let server = DiscordControlServer::new(http, bridge, db);
    mcp_router_with_server(server, auth_token)
}

/// Build an `axum::Router` from a pre-configured [`DiscordControlServer`]
/// (useful for tests or custom server configuration).
pub fn mcp_router_with_server(
    server: DiscordControlServer,
    auth_token: impl Into<String>,
) -> Router {
    let expected_token = Arc::new(auth_token.into());
    let service = StreamableHttpService::new(
        move || Ok(server.clone()),
        Arc::new(LocalSessionManager::default()),
        StreamableHttpServerConfig::default(),
    );

    Router::new()
        .nest_service("/mcp", service)
        .layer(middleware::from_fn_with_state(
            expected_token,
            bearer_auth_middleware,
        ))
}

async fn bearer_auth_middleware(
    State(expected_token): State<Arc<String>>,
    req: Request,
    next: Next,
) -> Response {
    let provided = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|val| val.to_str().ok())
        .and_then(|raw| raw.strip_prefix("Bearer "));

    match provided {
        Some(token) if !expected_token.is_empty() && token == expected_token.as_str() => {
            next.run(req).await
        }
        _ => (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "Unauthorized" })),
        )
            .into_response(),
    }
}
