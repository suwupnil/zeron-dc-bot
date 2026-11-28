use crate::agent::ModelInfo;
use crate::bridge::ApprovalRequest;
use crate::dashboard::{DashboardEvent, DashboardState};
use crate::db::{MemoryEntry, MessageRecord, SkillRecord};
use crate::github::sync::{
    list_synced_items, list_synced_repos_summary, sync_repo_to_db, sync_repo_to_discord,
    DiscordSyncRequest, DiscordSyncResult, GitHubSyncItem, GitHubSyncRepoSummary,
    SerenitySyncTransport,
};
use crate::github::GitHubRepoInfo;
use crate::state::SessionData;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::{Deserialize, Serialize};
use std::time::Duration;

#[derive(Debug, Serialize)]
pub struct ApiErrorBody {
    pub error: String,
}

fn api_error(status: StatusCode, msg: impl Into<String>) -> Response {
    (status, Json(ApiErrorBody { error: msg.into() })).into_response()
}

#[derive(Debug, Serialize)]
pub struct OverviewResponse {
    pub sessions: Vec<SessionData>,
    pub magpie_gateway_url: String,
    pub magpie_models: Vec<ModelInfo>,
    pub magpie_reachable: bool,
    pub pending_approvals: Vec<ApprovalRequest>,
    pub github_default_repo: Option<String>,
    pub github_summary: Vec<GitHubSyncRepoSummary>,
}

pub async fn get_overview(State(state): State<DashboardState>) -> Response {
    let sessions: Vec<SessionData> = {
        let map = state.app_state.sessions.read().await;
        let mut list: Vec<SessionData> = map.values().cloned().collect();
        list.sort_by_key(|a| std::cmp::Reverse(a.last_active_at));
        list
    };

    let (magpie_models, magpie_reachable) =
        match tokio::time::timeout(Duration::from_millis(800), state.magpie.list_models()).await {
            Ok(Ok(models)) => (models, true),
            _ => (Vec::new(), false),
        };

    let pending_approvals = state.bridge.list_pending_approvals().await;
    let github_summary = list_synced_repos_summary(&state.app_state.db)
        .await
        .unwrap_or_default();

    Json(OverviewResponse {
        sessions,
        magpie_gateway_url: state.app_state.config.magpie_gateway_url.clone(),
        magpie_models,
        magpie_reachable,
        pending_approvals,
        github_default_repo: state.github.default_repo().map(ToOwned::to_owned),
        github_summary,
    })
    .into_response()
}

#[derive(Debug, Deserialize)]
pub struct MessagesQuery {
    pub limit: Option<u32>,
    pub offset: Option<u32>,
}

#[derive(Debug, Serialize)]
pub struct MessagesResponse {
    pub channel_id: u64,
    pub messages: Vec<MessageRecord>,
}

pub async fn get_session_messages(
    State(state): State<DashboardState>,
    Path(channel_id): Path<u64>,
    Query(query): Query<MessagesQuery>,
) -> Response {
    let limit = query.limit.unwrap_or(50).clamp(1, 200);
    let offset = query.offset.unwrap_or(0);
    match state
        .app_state
        .db
        .get_channel_history(channel_id, limit, offset)
        .await
    {
        Ok(messages) => Json(MessagesResponse {
            channel_id,
            messages,
        })
        .into_response(),
        Err(e) => api_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

#[derive(Debug, Deserialize)]
pub struct MemoryQuery {
    pub q: Option<String>,
    pub scope: Option<String>,
    pub limit: Option<u32>,
}

#[derive(Debug, Serialize)]
pub struct MemoryListResponse {
    pub entries: Vec<MemoryEntry>,
}

pub async fn list_or_search_memory(
    State(state): State<DashboardState>,
    Query(query): Query<MemoryQuery>,
) -> Response {
    let limit = query.limit.unwrap_or(50).clamp(1, 200);
    let scope = query
        .scope
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let q = query.q.as_deref().map(str::trim).filter(|s| !s.is_empty());

    let res = if let Some(q_str) = q {
        state
            .app_state
            .db
            .search_memories(q_str, scope, limit)
            .await
    } else {
        state.app_state.db.list_memories(scope, limit).await
    };

    match res {
        Ok(entries) => Json(MemoryListResponse { entries }).into_response(),
        Err(e) => api_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

#[derive(Debug, Deserialize)]
pub struct CreateMemoryRequest {
    pub scope: Option<String>,
    pub title: String,
    pub content: String,
    pub tags: Option<String>,
    pub source: Option<String>,
}

pub async fn create_memory(
    State(state): State<DashboardState>,
    Json(body): Json<CreateMemoryRequest>,
) -> Response {
    let scope = body
        .scope
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("global");
    let title = body.title.trim();
    let content = body.content.trim();
    if title.is_empty() || content.is_empty() {
        return api_error(
            StatusCode::BAD_REQUEST,
            "Both 'title' and 'content' are required",
        );
    }
    let tags = body.tags.as_deref().unwrap_or("");
    let source = body.source.as_deref().unwrap_or("dashboard");

    match state
        .app_state
        .db
        .insert_memory(scope, title, content, tags, source)
        .await
    {
        Ok(id) => match state.app_state.db.get_memory(id).await {
            Ok(Some(entry)) => (StatusCode::CREATED, Json(entry)).into_response(),
            _ => (StatusCode::CREATED, Json(serde_json::json!({ "id": id }))).into_response(),
        },
        Err(e) => api_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

#[derive(Debug, Deserialize)]
pub struct UpdateMemoryRequest {
    pub title: String,
    pub content: String,
    pub tags: Option<String>,
}

pub async fn update_memory(
    State(state): State<DashboardState>,
    Path(id): Path<i64>,
    Json(body): Json<UpdateMemoryRequest>,
) -> Response {
    let title = body.title.trim();
    let content = body.content.trim();
    if title.is_empty() || content.is_empty() {
        return api_error(
            StatusCode::BAD_REQUEST,
            "Both 'title' and 'content' are required",
        );
    }
    let tags = body.tags.as_deref().unwrap_or("");
    match state
        .app_state
        .db
        .update_memory(id, title, content, tags)
        .await
    {
        Ok(true) => Json(serde_json::json!({ "updated": true, "id": id })).into_response(),
        Ok(false) => api_error(StatusCode::NOT_FOUND, format!("Memory {} not found", id)),
        Err(e) => api_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

pub async fn delete_memory(State(state): State<DashboardState>, Path(id): Path<i64>) -> Response {
    match state.app_state.db.delete_memory(id).await {
        Ok(true) => Json(serde_json::json!({ "deleted": true, "id": id })).into_response(),
        Ok(false) => api_error(StatusCode::NOT_FOUND, format!("Memory {} not found", id)),
        Err(e) => api_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

#[derive(Debug, Deserialize)]
pub struct SkillsQuery {
    pub q: Option<String>,
    pub channel_id: Option<u64>,
    pub limit: Option<u32>,
}

#[derive(Debug, Serialize)]
pub struct SkillsResponse {
    pub skills: Vec<SkillRecord>,
    pub channel_toggles: Vec<(String, bool)>,
}

pub async fn list_skills(
    State(state): State<DashboardState>,
    Query(query): Query<SkillsQuery>,
) -> Response {
    let limit = query.limit.unwrap_or(100).clamp(1, 200);
    let q = query.q.as_deref().map(str::trim).filter(|s| !s.is_empty());

    let skills = match if let Some(q_str) = q {
        state.app_state.db.search_skills(q_str, limit).await
    } else {
        state.app_state.db.list_skills(limit).await
    } {
        Ok(s) => s,
        Err(e) => return api_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    };

    let channel_toggles = if let Some(cid) = query.channel_id {
        state
            .app_state
            .db
            .list_channel_skills(cid)
            .await
            .unwrap_or_default()
    } else {
        Vec::new()
    };

    Json(SkillsResponse {
        skills,
        channel_toggles,
    })
    .into_response()
}

#[derive(Debug, Deserialize)]
pub struct ToggleSkillRequest {
    pub channel_id: u64,
    pub enabled: bool,
}

pub async fn toggle_channel_skill(
    State(state): State<DashboardState>,
    Path(name): Path<String>,
    Json(body): Json<ToggleSkillRequest>,
) -> Response {
    match state
        .app_state
        .db
        .set_channel_skill_enabled(body.channel_id, &name, body.enabled)
        .await
    {
        Ok(()) => Json(serde_json::json!({
            "channel_id": body.channel_id,
            "skill_name": name,
            "enabled": body.enabled,
        }))
        .into_response(),
        Err(e) => api_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

#[derive(Debug, Deserialize)]
pub struct ResolveApprovalRequest {
    pub approved: bool,
    pub actor_user_id: Option<u64>,
    pub is_guild_moderator: Option<bool>,
    pub reason: Option<String>,
}

pub async fn resolve_approval(
    State(state): State<DashboardState>,
    Path(id): Path<String>,
    Json(body): Json<ResolveApprovalRequest>,
) -> Response {
    let actor_user_id = body.actor_user_id.unwrap_or(0);
    // Authenticated dashboard operators act as moderators by default unless explicitly restricted.
    let is_guild_moderator = body.is_guild_moderator.unwrap_or(true);

    match state
        .bridge
        .resolve_approval(
            &id,
            actor_user_id,
            is_guild_moderator,
            body.approved,
            body.reason.clone(),
        )
        .await
    {
        Ok(req) => {
            state.publish_event(DashboardEvent::ApprovalResolved {
                id: req.id.clone(),
                approved: body.approved,
                resolved_by: actor_user_id,
                reason: body.reason,
            });
            Json(req).into_response()
        }
        Err(e) => {
            let msg = e.to_string();
            let status = if msg.contains("not found") {
                StatusCode::NOT_FOUND
            } else if msg.contains("not authorized") {
                StatusCode::FORBIDDEN
            } else {
                StatusCode::BAD_REQUEST
            };
            api_error(status, msg)
        }
    }
}

#[derive(Debug, Serialize)]
pub struct GitHubReposResponse {
    pub default_repo: Option<String>,
    pub repos: Vec<GitHubRepoInfo>,
    pub synced_summary: Vec<GitHubSyncRepoSummary>,
    pub recent_items: Vec<GitHubSyncItem>,
}

pub async fn list_github_repos(State(state): State<DashboardState>) -> Response {
    let synced_summary = list_synced_repos_summary(&state.app_state.db)
        .await
        .unwrap_or_default();
    let recent_items = list_synced_items(&state.app_state.db, None, 50)
        .await
        .unwrap_or_default();

    let mut repos =
        match tokio::time::timeout(Duration::from_secs(3), state.github.list_repos(50)).await {
            Ok(Ok(list)) => list,
            _ => Vec::new(),
        };

    if repos.is_empty() {
        if let Some(default_slug) = state.github.default_repo() {
            repos.push(GitHubRepoInfo {
                full_name: default_slug.to_string(),
                name: default_slug
                    .split('/')
                    .nth(1)
                    .unwrap_or(default_slug)
                    .to_string(),
                description: None,
                html_url: Some(format!("https://github.com/{}", default_slug)),
                private: false,
                default_branch: None,
            });
        }
    }

    Json(GitHubReposResponse {
        default_repo: state.github.default_repo().map(ToOwned::to_owned),
        repos,
        synced_summary,
        recent_items,
    })
    .into_response()
}

#[derive(Debug, Deserialize)]
pub struct SyncGitHubRequest {
    pub repo: Option<String>,
}

pub async fn sync_github_repo(
    State(state): State<DashboardState>,
    Json(body): Json<SyncGitHubRequest>,
) -> Response {
    let repo_slug = body
        .repo
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| state.github.default_repo().map(ToOwned::to_owned));

    let Some(repo) = repo_slug else {
        return api_error(
            StatusCode::BAD_REQUEST,
            "No repository specified and no GITHUB_REPO or .git/config remote detected",
        );
    };

    match sync_repo_to_db(&state.github, &state.app_state.db, &repo).await {
        Ok(summary) => {
            state.publish_event(DashboardEvent::GitHubSynced {
                repo: summary.repo.clone(),
                prs: summary.prs,
                issues: summary.issues,
                workflows: summary.workflows,
                synced_at: summary.synced_at,
            });
            Json(summary).into_response()
        }
        Err(e) => api_error(StatusCode::BAD_GATEWAY, e.to_string()),
    }
}

pub async fn sync_github_to_discord(
    State(state): State<DashboardState>,
    Json(req): Json<DiscordSyncRequest>,
) -> Response {
    let Some(http) = state.discord_http.as_ref() else {
        return api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Discord HTTP client is not configured",
        );
    };

    let transport = SerenitySyncTransport::new(http.clone());
    match sync_repo_to_discord(&transport, &state.app_state.db, &req).await {
        Ok(result) => {
            publish_discord_sync(&state, &req, &result);
            Json(result).into_response()
        }
        Err(e) => api_error(StatusCode::BAD_REQUEST, e.to_string()),
    }
}

fn publish_discord_sync(
    state: &DashboardState,
    req: &DiscordSyncRequest,
    result: &DiscordSyncResult,
) {
    state.publish_event(DashboardEvent::DiscordSynced {
        guild_id: req.guild_id,
        repos: req.repos.clone(),
        mode: result.mode.clone(),
        created_channels: result.created_channels.len(),
    });
}
