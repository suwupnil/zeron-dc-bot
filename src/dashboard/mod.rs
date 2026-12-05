pub mod api;
pub mod assets;
pub mod preview;
pub mod ws;

use crate::agent::{AgentEvent, MagpieClient};
use crate::bridge::{ApprovalRequest, InteractionBridge};
use crate::github::GitHubClient;
use crate::state::AppState;
use axum::extract::{Request, State};
use axum::http::{header::AUTHORIZATION, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use tokio::sync::broadcast;

/// Real-time events broadcast over `/dashboard/ws`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum DashboardEvent {
    AgentEvent {
        channel_id: u64,
        event: AgentEvent,
    },
    ApprovalPending(ApprovalRequest),
    ApprovalResolved {
        id: String,
        approved: bool,
        resolved_by: u64,
        reason: Option<String>,
    },
    #[serde(rename = "github_synced")]
    GitHubSynced {
        repo: String,
        prs: usize,
        issues: usize,
        workflows: usize,
        synced_at: u64,
    },
    DiscordSynced {
        guild_id: u64,
        repos: Vec<String>,
        mode: String,
        created_channels: usize,
    },
}

/// Shared state for the embedded Axum `/dashboard` router.
#[derive(Clone)]
pub struct DashboardState {
    pub app_state: AppState,
    pub bridge: Arc<InteractionBridge>,
    pub github: Arc<GitHubClient>,
    pub magpie: Arc<MagpieClient>,
    pub discord_http: Option<Arc<serenity::http::Http>>,
    pub events_tx: broadcast::Sender<DashboardEvent>,
    pub dashboard_secret: String,
}

impl DashboardState {
    pub fn new(app_state: AppState, bridge: Arc<InteractionBridge>) -> Self {
        let github = app_state.github.clone().unwrap_or_else(|| {
            match GitHubClient::from_config(&app_state.config) {
                Ok(client) => Arc::new(client),
                Err(_) => Arc::new(
                    GitHubClient::with_base_uri(None, None, app_state.config.github_repo.clone())
                        .expect("default octocrab client should build"),
                ),
            }
        });
        let magpie = Arc::new(MagpieClient::from_config(&app_state.config));
        let discord_http = if app_state.config.discord_token.trim().is_empty() {
            None
        } else {
            Some(Arc::new(serenity::http::Http::new(
                &app_state.config.discord_token,
            )))
        };
        let events_tx = app_state.dashboard_events.clone();
        let dashboard_secret = app_state.config.dashboard_secret.clone();

        Self {
            app_state,
            bridge,
            github,
            magpie,
            discord_http,
            events_tx,
            dashboard_secret,
        }
    }

    pub fn with_github(mut self, github: Arc<GitHubClient>) -> Self {
        self.github = github;
        self
    }

    pub fn with_magpie(mut self, magpie: Arc<MagpieClient>) -> Self {
        self.magpie = magpie;
        self
    }

    pub fn with_discord_http(mut self, http: Arc<serenity::http::Http>) -> Self {
        self.discord_http = Some(http);
        self
    }

    pub fn publish_event(&self, event: DashboardEvent) {
        let _ = self.events_tx.send(event);
    }
}

/// Constant-time-friendly bearer token check for `/dashboard/api/*` and `/dashboard/ws`.
pub async fn require_dashboard_auth(
    State(state): State<DashboardState>,
    req: Request,
    next: Next,
) -> Response {
    let expected = state.dashboard_secret.trim();
    if expected.is_empty() {
        return (
            StatusCode::UNAUTHORIZED,
            Json(serde_json::json!({ "error": "Unauthorized: DASHBOARD_SECRET not configured" })),
        )
            .into_response();
    }

    let provided = req
        .headers()
        .get(AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "))
        .map(str::trim);

    match provided {
        Some(token) if constant_time_eq(token.as_bytes(), expected.as_bytes()) => {
            next.run(req).await
        }
        _ => (
            StatusCode::UNAUTHORIZED,
            Json(serde_json::json!({ "error": "Unauthorized" })),
        )
            .into_response(),
    }
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

#[derive(Deserialize)]
struct ActivityModeQuery {
    channel_id: u64,
}

async fn activity_mode_handler(
    State(state): State<DashboardState>,
    axum::extract::Query(q): axum::extract::Query<ActivityModeQuery>,
) -> Response {
    match state.app_state.get_activity_mode(q.channel_id) {
        Some(mode) => Json(serde_json::json!(mode)).into_response(),
        None => (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "mode": null })),
        )
            .into_response(),
    }
}

/// Build the embedded Axum `/dashboard` router.
///
/// - `GET /dashboard` and `GET /dashboard/` serve the zero-Node embedded SPA without
///   embedding any secrets in `index.html`.
/// - `/dashboard/api/*` and `/dashboard/ws` are protected by `Authorization: Bearer <DASHBOARD_SECRET>`.
pub fn dashboard_router(state: DashboardState) -> Router {
    let protected = Router::new()
        .route("/dashboard/api/overview", get(api::get_overview))
        .route(
            "/dashboard/api/sessions/{channel_id}/messages",
            get(api::get_session_messages),
        )
        .route("/dashboard/api/skills", get(api::list_skills))
        .route(
            "/dashboard/api/skills/{name}/toggle",
            post(api::toggle_channel_skill),
        )
        .route("/dashboard/api/approvals/{id}", post(api::resolve_approval))
        .route("/dashboard/api/github/repos", get(api::list_github_repos))
        .route("/dashboard/api/github/sync", post(api::sync_github_repo))
        .route(
            "/dashboard/api/github/sync-discord",
            post(api::sync_github_to_discord),
        )
        .route("/dashboard/ws", get(ws::ws_handler))
        .route("/__activity_mode", get(activity_mode_handler))
        .route("/preview/{port}", any(preview::preview_root_handler))
        .route("/preview/{port}/", any(preview::preview_root_handler))
        .route(
            "/preview/{port}/{*subpath}",
            any(preview::preview_path_handler),
        )
        .layer(middleware::from_fn_with_state(
            state.clone(),
            require_dashboard_auth,
        ));

    Router::new()
        .route("/dashboard", get(assets::serve_index))
        .route("/dashboard/", get(assets::serve_index))
        .merge(protected)
        .with_state(state)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::ApprovalDecision;
    use crate::config::Config;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};

    async fn spawn_test_dashboard() -> (String, DashboardState, Arc<InteractionBridge>) {
        let dir = tempfile::tempdir().unwrap();
        let cfg = Config {
            session_storage_path: dir.path().join("sessions.json"),
            sqlite_db_path: dir.path().join("sidnorez.db"),
            dashboard_secret: "super-secret-dashboard-token".to_string(),
            ..Default::default()
        };
        // Keep tempdir alive by leaking it in test or using in-memory fallback;
        // DbStore is already open in AppState::new, so forgetting dir keeps SQLite path valid.
        std::mem::forget(dir);

        let app_state = AppState::new(cfg);
        let bridge = Arc::new(InteractionBridge::default());
        let dash_state = DashboardState::new(app_state, bridge.clone());
        let app = dashboard_router(dash_state.clone());

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        (format!("http://{}", addr), dash_state, bridge)
    }

    #[tokio::test]
    async fn test_dashboard_auth_and_endpoints() {
        let (base_url, _state, bridge) = spawn_test_dashboard().await;
        let client = reqwest::Client::new();

        // 1. Public SPA serves HTML without leaking DASHBOARD_SECRET
        let spa_resp = client
            .get(format!("{}/dashboard", base_url))
            .send()
            .await
            .unwrap();
        assert_eq!(spa_resp.status(), StatusCode::OK);
        let html = spa_resp.text().await.unwrap();
        assert!(html.contains("Sidnorez Control Dashboard"));
        assert!(!html.contains("super-secret-dashboard-token"));

        // 2. Protected endpoints reject missing or wrong Bearer token with 401
        let unauth = client
            .get(format!("{}/dashboard/api/overview", base_url))
            .send()
            .await
            .unwrap();
        assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

        let wrong_auth = client
            .get(format!("{}/dashboard/api/overview", base_url))
            .header("Authorization", "Bearer wrong-token")
            .send()
            .await
            .unwrap();
        assert_eq!(wrong_auth.status(), StatusCode::UNAUTHORIZED);

        // 3. Valid Bearer token returns overview
        let ok_overview = client
            .get(format!("{}/dashboard/api/overview", base_url))
            .header("Authorization", "Bearer super-secret-dashboard-token")
            .send()
            .await
            .unwrap();
        assert_eq!(ok_overview.status(), StatusCode::OK);
        let overview_json: serde_json::Value = ok_overview.json().await.unwrap();
        assert!(overview_json["sessions"].is_array());
        assert!(overview_json["pending_approvals"].is_array());

        // 4. Approval resolution resolves InteractionBridge oneshot
        let (req, rx) = bridge
            .register_approval(4242, Some(777), "shell", "Run cargo test", None, None)
            .await;

        let resolve_resp = client
            .post(format!("{}/dashboard/api/approvals/{}", base_url, req.id))
            .header("Authorization", "Bearer super-secret-dashboard-token")
            .json(&serde_json::json!({
                "approved": true,
                "actor_user_id": 777
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(resolve_resp.status(), StatusCode::OK);
        let decision = rx.await.unwrap();
        assert_eq!(decision, ApprovalDecision::Approved { resolved_by: 777 });
    }

    #[tokio::test]
    async fn test_dashboard_ws_auth_and_broadcast() {
        let (base_url, dash_state, _bridge) = spawn_test_dashboard().await;
        let host_port = base_url.trim_start_matches("http://");

        // 1. Unauthenticated WS upgrade is rejected (401)
        let mut unauth_stream = TcpStream::connect(host_port).await.unwrap();
        let unauth_req = format!(
            "GET /dashboard/ws HTTP/1.1\r\nHost: {}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n",
            host_port
        );
        unauth_stream
            .write_all(unauth_req.as_bytes())
            .await
            .unwrap();
        let mut unauth_buf = [0u8; 512];
        let n = unauth_stream.read(&mut unauth_buf).await.unwrap();
        let unauth_resp = String::from_utf8_lossy(&unauth_buf[..n]);
        assert!(unauth_resp.starts_with("HTTP/1.1 401"));

        // 2. Authenticated WS upgrade succeeds (101 Switching Protocols) and receives hello + broadcast event
        let mut ws_stream = TcpStream::connect(host_port).await.unwrap();
        let auth_req = format!(
            "GET /dashboard/ws HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer super-secret-dashboard-token\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n",
            host_port
        );
        ws_stream.write_all(auth_req.as_bytes()).await.unwrap();

        let mut buf = vec![0u8; 4096];
        let mut collected = Vec::new();
        // Read handshake + hello frame
        for _ in 0..5 {
            let n = tokio::time::timeout(
                std::time::Duration::from_millis(500),
                ws_stream.read(&mut buf),
            )
            .await
            .unwrap()
            .unwrap();
            if n == 0 {
                break;
            }
            collected.extend_from_slice(&buf[..n]);
            if String::from_utf8_lossy(&collected).contains("\"type\":\"hello\"") {
                break;
            }
        }
        let initial_text = String::from_utf8_lossy(&collected);
        assert!(initial_text.contains("HTTP/1.1 101 Switching Protocols"));
        assert!(initial_text.contains("\"type\":\"hello\""));

        dash_state.publish_event(DashboardEvent::GitHubSynced {
            repo: "suwupnil/zeron-dc-bot".to_string(),
            prs: 2,
            issues: 3,
            workflows: 1,
            synced_at: 123456,
        });

        let mut event_bytes = Vec::new();
        for _ in 0..5 {
            let n = tokio::time::timeout(
                std::time::Duration::from_millis(500),
                ws_stream.read(&mut buf),
            )
            .await
            .unwrap()
            .unwrap();
            if n == 0 {
                break;
            }
            event_bytes.extend_from_slice(&buf[..n]);
            if String::from_utf8_lossy(&event_bytes).contains("suwupnil/zeron-dc-bot") {
                break;
            }
        }
        let event_text = String::from_utf8_lossy(&event_bytes);
        assert!(event_text.contains("github_synced"));
        assert!(event_text.contains("suwupnil/zeron-dc-bot"));
    }

    #[tokio::test]
    async fn test_preview_localhost_proxy_and_auth() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        // Start a mock localhost web app
        let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = upstream.local_addr().unwrap().port();
        assert!(port >= 1024);

        tokio::spawn(async move {
            for _ in 0..2 {
                if let Ok((mut sock, _)) = upstream.accept().await {
                    let mut buf = [0u8; 1024];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    let req_str = String::from_utf8_lossy(&buf[..n]);
                    assert!(req_str.contains("GET /hello") || req_str.contains("GET / "));
                    let resp = "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nX-Frame-Options: DENY\r\nContent-Length: 17\r\n\r\n<h1>Preview!</h1>";
                    let _ = sock.write_all(resp.as_bytes()).await;
                }
            }
        });

        let (base_url, dash_state, _bridge) = spawn_test_dashboard().await;
        let secret = dash_state.dashboard_secret.clone();

        let client = reqwest::Client::new();
        // Unauthorized request must fail with 401
        let unauth = client
            .get(format!("{}/preview/{}/hello", base_url, port))
            .send()
            .await
            .unwrap();
        assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

        // Authorized request must proxy cleanly and strip X-Frame-Options
        let ok = client
            .get(format!("{}/preview/{}/hello", base_url, port))
            .header(AUTHORIZATION, format!("Bearer {}", secret))
            .send()
            .await
            .unwrap();
        assert_eq!(ok.status(), StatusCode::OK);
        assert!(ok.headers().get("x-frame-options").is_none());
        let body = ok.text().await.unwrap();
        assert_eq!(body, "<h1>Preview!</h1>");

        // Trailing slash root `/preview/{port}/` must also return 200 OK
        let root_slash = client
            .get(format!("{}/preview/{}/", base_url, port))
            .header(AUTHORIZATION, format!("Bearer {}", secret))
            .send()
            .await
            .unwrap();
        assert_eq!(root_slash.status(), StatusCode::OK);
        assert_eq!(root_slash.text().await.unwrap(), "<h1>Preview!</h1>");
    }
}
