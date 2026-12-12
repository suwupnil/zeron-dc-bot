use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures::StreamExt;
use reqwest::header::HeaderMap;
use rig_agent::agent::MultiTurnStreamItem;
use rig_agent::AgentBuilder;
use rig_core::http_client::{
    BoxedStream, Bytes, Error as RigHttpError, HttpClientExt, LazyBody, MultipartForm, Request,
    Response, StreamingResponse,
};
use rig_core::message::{AssistantContent, Message, ToolResultContent};
use rig_core::providers::openai::{OpenAIConfig, Route};
use rig_core::streaming::{Item, StreamEvent};
use serenity::http::Http;
use tokio::sync::{broadcast, mpsc};
use tokio_util::sync::CancellationToken;
use tracing::warn;
use uuid::Uuid;

use crate::agent::tools::fs::{
    CopyFileTool, DeleteFileTool, EditFileTool, GrepTool, ListDirTool, ReadFileTool, SendFileTool,
    WorkspaceOrganiseTool, WriteFileTool,
};
use crate::agent::tools::history_tools::SearchHistoryTool;
use crate::agent::tools::manual::ManualTool;
use crate::agent::tools::mcp_loader::{AvailableMcpServer, UseServerTool};
use crate::agent::tools::shell::ShellExecTool;
use crate::agent::tools::skill_tools::SkillReadTool;
use crate::agent::tools::{ApprovalHook, ToolExecutionContext};
use crate::agent::{
    AgentBackend, AgentEvent, AgentTurnOutput, BackendSessionHandle, ChatMessageRecord,
    CompactionResult, ContextStats, HarnessInfo, MagpieClient, ModelInfo, RecordedToolCall,
    SessionSpec,
};
use crate::bridge::InteractionBridge;
use crate::dashboard::DashboardEvent;
use crate::db::history::{MessageRecord, NewMessage};
use crate::db::DbStore;
use crate::error::{BotError, BotResult};
use crate::state::{SessionData, SessionOrigin};

const MAX_HISTORY_FETCH: u32 = 400;
const DEFAULT_CONTEXT_WINDOW_TOKENS: usize = 128_000;
const COMPACTION_TRIGGER_RATIO: f64 = 0.82;
const COMPACTION_KEEP_RECENT_TOKENS: usize = 16_000;
const MAX_SKILLS_CONTEXT: u32 = 100;
const MAX_SKILLS_PREAMBLE_TOKENS: usize = 4_000;
const DEFAULT_MAX_AGENT_TURNS: usize = 9999;

/// Transport details for an external MCP server (`rig-rmcp`).
#[derive(Debug, Clone)]
pub enum McpTransportKind {
    StreamableHttp {
        url: String,
        bearer_token: Option<String>,
    },
    Stdio {
        command: String,
        args: Vec<String>,
    },
}

/// Optional external MCP server endpoint for `rig-rmcp`.
#[derive(Debug, Clone)]
pub struct McpEndpointConfig {
    pub name: String,
    pub description: String,
    pub always_loaded: bool,
    pub transport: McpTransportKind,
}

impl McpEndpointConfig {
    pub fn display_target(&self) -> String {
        match &self.transport {
            McpTransportKind::StreamableHttp { url, .. } => url.clone(),
            McpTransportKind::Stdio { command, args } => format!("{} {}", command, args.join(" ")),
        }
    }
}

fn classify_mcp_endpoint(url: &str) -> (&'static str, &'static str, bool) {
    let lower = url.trim_end_matches('/').to_ascii_lowercase();
    if lower.ends_with("/memory") {
        (
            "magpie-memory",
            "Cross-agent persistent memory (`memory_search`, `memory_save`, `memory_forget`, `memory_context`)",
            true,
        )
    } else if lower.ends_with("/web-search") {
        (
            "magpie-web-search",
            "Live web search and URL fetching (`web_search`, `web_fetch`)",
            false,
        )
    } else if lower.ends_with("/image") {
        (
            "magpie-image",
            "Image and video generation (`generate_image`, `generate_video`, `generation_result`)",
            false,
        )
    } else if lower.ends_with("/mcp") {
        (
            "sidnorez-discord-control",
            "Discord server/channel/user management, DMs, localhost previews, and scheduled automations",
            false,
        )
    } else {
        ("custom-mcp", "External Streamable HTTP MCP server", true)
    }
}

fn estimate_tokens(text: &str) -> usize {
    text.len().div_ceil(4)
}

/// Custom `HttpClientExt` transport that attaches Magpie caller metadata headers
/// to every outgoing request made by `rig-core`.
#[derive(Clone)]
struct MagpieHttpTransport {
    client: reqwest::Client,
    extra_headers: HeaderMap,
}

impl MagpieHttpTransport {
    fn new(extra_headers: HeaderMap) -> Self {
        let client = reqwest::Client::builder()
            .user_agent("sidnorez/1.0")
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(180))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            client,
            extra_headers,
        }
    }

    #[allow(clippy::result_large_err)]
    fn build_reqwest(&self, req: Request<Bytes>) -> Result<reqwest::Request, RigHttpError> {
        let (mut parts, body) = req.into_parts();
        for (k, v) in &self.extra_headers {
            parts.headers.insert(k.clone(), v.clone());
        }
        self.client
            .request(parts.method, parts.uri.to_string())
            .headers(parts.headers)
            .body(body)
            .build()
            .map_err(RigHttpError::transient)
    }
}

impl HttpClientExt for MagpieHttpTransport {
    fn send(
        &self,
        req: Request<Bytes>,
    ) -> impl std::future::Future<Output = rig_core::http_client::Result<Response<LazyBody>>>
           + Send
           + 'static {
        let built = self.build_reqwest(req);
        let client = self.client.clone();
        async move {
            let request = built?;
            let resp = client
                .execute(request)
                .await
                .map_err(RigHttpError::transient)?;
            let status = resp.status();
            let headers = resp.headers().clone();
            if !status.is_success() {
                let body = resp.text().await.unwrap_or_default();
                return Err(RigHttpError::non_success_with_details(
                    status, headers, body,
                ));
            }
            let mut builder = Response::builder().status(status);
            if let Some(h) = builder.headers_mut() {
                *h = headers;
            }
            let lazy: LazyBody =
                Box::pin(async move { resp.bytes().await.map_err(RigHttpError::transient) });
            builder.body(lazy).map_err(RigHttpError::Protocol)
        }
    }

    #[allow(clippy::manual_async_fn)]
    fn send_multipart(
        &self,
        _req: Request<MultipartForm>,
    ) -> impl std::future::Future<Output = rig_core::http_client::Result<Response<LazyBody>>>
           + Send
           + 'static {
        async move {
            Err(RigHttpError::permanent(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "Multipart requests are not used by Magpie chat completions",
            )))
        }
    }

    #[allow(clippy::result_large_err)]
    fn send_streaming(
        &self,
        req: Request<Bytes>,
    ) -> impl std::future::Future<Output = rig_core::http_client::Result<StreamingResponse>> + Send
    {
        let built = self.build_reqwest(req);
        let client = self.client.clone();
        async move {
            let request = built?;
            let resp = client
                .execute(request)
                .await
                .map_err(RigHttpError::transient)?;
            let status = resp.status();
            let headers = resp.headers().clone();
            if !status.is_success() {
                let body = resp.text().await.unwrap_or_default();
                return Err(RigHttpError::non_success_with_details(
                    status, headers, body,
                ));
            }
            let mut builder = Response::builder().status(status);
            if let Some(h) = builder.headers_mut() {
                *h = headers;
            }
            let stream: BoxedStream = Box::pin(resp.bytes_stream().map(|chunk| {
                chunk.map_err(|e| {
                    tracing::warn!(
                        "Magpie stream decode/body error (likely upstream provider reset or malformed chunk): {}",
                        e
                    );
                    RigHttpError::transient(e)
                })
            }));
            builder.body(stream).map_err(RigHttpError::Protocol)
        }
    }
}

/// RAII guard to remove an active `CancellationToken` when a turn finishes or errors.
struct CancellationGuard {
    map: Arc<Mutex<HashMap<u64, (u64, CancellationToken)>>>,
    channel_id: u64,
    turn_id: u64,
}

impl Drop for CancellationGuard {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.map.lock() {
            if let Some((existing_id, _)) = guard.get(&self.channel_id) {
                if *existing_id == self.turn_id {
                    guard.remove(&self.channel_id);
                }
            }
        }
    }
}

static NEXT_TURN_ID: AtomicU64 = AtomicU64::new(1);

/// Native Rust AI agent backend powered by `rig-core` + `rig-agent` + Magpie `/v1`.
#[derive(Clone)]
pub struct RigNativeBackend {
    magpie: MagpieClient,
    db: DbStore,
    bridge: Option<InteractionBridge>,
    http: Option<Arc<Http>>,
    default_model: Option<String>,
    approval_timeout: Duration,
    approval_hook: Option<Arc<dyn ApprovalHook>>,
    dashboard_events: Option<broadcast::Sender<DashboardEvent>>,
    decision: Option<crate::decision::DecisionClient>,
    browser: Option<crate::browser::BrowserManager>,
    mcp_endpoints: Vec<McpEndpointConfig>,
    enabled_mcp_by_channel: Arc<Mutex<HashMap<u64, HashSet<String>>>>,
    active_cancellations: Arc<Mutex<HashMap<u64, (u64, CancellationToken)>>>,
}

impl RigNativeBackend {
    pub fn new(magpie: MagpieClient, db: DbStore) -> Self {
        Self {
            magpie,
            db,
            bridge: None,
            http: None,
            default_model: None,
            approval_timeout: Duration::from_secs(300),
            approval_hook: None,
            dashboard_events: None,
            decision: None,
            browser: None,
            mcp_endpoints: Vec::new(),
            enabled_mcp_by_channel: Arc::new(Mutex::new(HashMap::new())),
            active_cancellations: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub fn with_bridge(mut self, bridge: InteractionBridge) -> Self {
        self.bridge = Some(bridge);
        self
    }

    pub fn with_http(mut self, http: Arc<Http>) -> Self {
        self.http = Some(http);
        self
    }

    pub fn with_default_model(mut self, model: Option<String>) -> Self {
        self.default_model = model
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        self
    }

    pub fn with_approval_timeout(mut self, timeout: Duration) -> Self {
        self.approval_timeout = timeout;
        self
    }

    pub fn with_approval_hook(mut self, hook: Arc<dyn ApprovalHook>) -> Self {
        self.approval_hook = Some(hook);
        self
    }

    pub fn with_dashboard_events(mut self, tx: broadcast::Sender<DashboardEvent>) -> Self {
        self.dashboard_events = Some(tx);
        self
    }

    pub fn with_decision(mut self, decision: crate::decision::DecisionClient) -> Self {
        self.decision = Some(decision);
        self
    }

    pub fn with_browser(mut self, browser: crate::browser::BrowserManager) -> Self {
        self.browser = Some(browser);
        self
    }

    pub fn with_mcp_endpoint(
        mut self,
        url: impl Into<String>,
        bearer_token: Option<String>,
    ) -> Self {
        let url_str = url.into();
        let (name, description, always_loaded) = classify_mcp_endpoint(&url_str);
        self.mcp_endpoints.push(McpEndpointConfig {
            name: name.to_string(),
            description: description.to_string(),
            always_loaded,
            transport: McpTransportKind::StreamableHttp {
                url: url_str,
                bearer_token,
            },
        });
        self
    }

    pub fn with_stdio_mcp_endpoint(
        mut self,
        name: impl Into<String>,
        description: impl Into<String>,
        always_loaded: bool,
        command: impl Into<String>,
        args: Vec<String>,
    ) -> Self {
        self.mcp_endpoints.push(McpEndpointConfig {
            name: name.into(),
            description: description.into(),
            always_loaded,
            transport: McpTransportKind::Stdio {
                command: command.into(),
                args,
            },
        });
        self
    }

    pub fn magpie(&self) -> &MagpieClient {
        &self.magpie
    }

    async fn resolve_model_id(&self, session: &SessionData) -> BotResult<String> {
        if let Some(m) = session
            .model
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("default"))
        {
            return Ok(m.to_string());
        }
        if let Some(m) = self
            .default_model
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("default"))
        {
            return Ok(m.to_string());
        }
        if let Some(m) = crate::agent::MagpieAgentConfig::load_default().and_then(|c| c.model) {
            return Ok(m);
        }
        let models = self.magpie.list_models().await?;
        models.into_iter().next().map(|m| m.id).ok_or_else(|| {
            BotError::Rig("No model configured and Magpie /v1/models returned empty".into())
        })
    }

    async fn resolve_context_window(&self, model_id: &str) -> usize {
        if let Ok(models) = self.magpie.list_models().await {
            if let Some(m) = models.into_iter().find(|m| m.id == model_id) {
                if let Some(w) = m.context_window.filter(|w| *w >= 4_096) {
                    return w as usize;
                }
            }
        }
        DEFAULT_CONTEXT_WINDOW_TOKENS
    }

    async fn fetch_session_records(&self, session: &SessionData) -> BotResult<Vec<MessageRecord>> {
        let own_records = self
            .db
            .get_chat_history(&session.chat_id, MAX_HISTORY_FETCH)
            .await?;

        let own_has_summary = own_records.iter().any(|r| r.role == "summary");
        let mut records = Vec::new();
        if !own_has_summary {
            if let Some(ref parent_chat_id) = session.parent_chat_id {
                let parent_records = self
                    .db
                    .get_chat_history(parent_chat_id, MAX_HISTORY_FETCH)
                    .await?;
                let (parent_summary, parent_tail) =
                    Self::slice_after_latest_summary(&parent_records);
                if let Some(s) = parent_summary {
                    records.push(s.clone());
                }
                records.extend(parent_tail.into_iter().cloned());
            }
        }
        records.extend(own_records);

        if records.is_empty() && session.origin == SessionOrigin::Tag {
            records = self
                .db
                .get_channel_history(session.channel_id, MAX_HISTORY_FETCH, 0)
                .await?;
        }
        Ok(records)
    }

    fn slice_after_latest_summary(
        records: &[MessageRecord],
    ) -> (Option<&MessageRecord>, Vec<&MessageRecord>) {
        let latest_summary = records.iter().rev().find(|r| r.role == "summary");
        let cutoff_id = latest_summary
            .and_then(|s| s.tool_calls_json.as_deref())
            .and_then(|json| serde_json::from_str::<serde_json::Value>(json).ok())
            .and_then(|v| v.get("compacted_up_to_id").and_then(|n| n.as_i64()))
            .or_else(|| latest_summary.map(|s| s.id))
            .unwrap_or(0);
        let tail: Vec<&MessageRecord> = records
            .iter()
            .filter(|r| r.role != "summary" && r.id > cutoff_id)
            .collect();
        (latest_summary, tail)
    }

    fn record_to_rig_message(rec: &MessageRecord) -> Option<Message> {
        let content = rec.content.trim();
        if content.is_empty() {
            return None;
        }
        match rec.role.as_str() {
            "summary" => Some(Message::user(format!(
                "[Compacted Conversation Summary]\n{}",
                content
            ))),
            "assistant" => Some(Message::assistant(content)),
            "user" => {
                let text = match rec.author_name.as_deref().filter(|s| !s.is_empty()) {
                    Some(author) => format!("[{}]: {}", author, content),
                    None => content.to_string(),
                };
                Some(Message::user(text))
            }
            _ => None,
        }
    }

    async fn summarize_with_magpie(
        &self,
        model_id: &str,
        transcript: &str,
        focus: Option<&str>,
    ) -> BotResult<String> {
        let fast_model = if let Ok(models) = self.magpie.list_models().await {
            models
                .iter()
                .find(|m| {
                    let id = m.id.to_ascii_lowercase();
                    id.contains("flash") || id.contains("mini") || id.contains("haiku")
                })
                .map(|m| m.id.clone())
                .unwrap_or_else(|| model_id.to_string())
        } else {
            model_id.to_string()
        };

        let focus_note = focus
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|f| format!("\nPrioritize preserving details relevant to: {f}"))
            .unwrap_or_default();
        let system_prompt = format!(
            "Summarize this conversation history concisely for an engineering assistant continuing the session. \
             Preserve key decisions, file paths, user preferences, active tasks, and unresolved questions. \
             Use crisp bullet points under 600 words.{focus_note}"
        );

        let url = format!(
            "{}/chat/completions",
            self.magpie.base_url().trim_end_matches('/')
        );
        let mut req = self
            .magpie
            .http_client()
            .post(url)
            .timeout(Duration::from_secs(45))
            .json(&serde_json::json!({
                "model": fast_model,
                "messages": [
                    { "role": "system", "content": system_prompt },
                    { "role": "user", "content": transcript }
                ],
                "temperature": 0.2,
                "max_tokens": 1000
            }));
        if let Some(key) = self.magpie.api_key() {
            req = req.bearer_auth(key);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| BotError::Rig(format!("Compaction request failed: {e}")))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            return Err(BotError::Rig(format!(
                "Compaction returned HTTP {status}: {body}"
            )));
        }
        let json: serde_json::Value = resp
            .json()
            .await
            .map_err(|e| BotError::Rig(format!("Compaction JSON decode failed: {e}")))?;
        let summary = json["choices"][0]["message"]["content"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| BotError::Rig("Compaction returned empty summary".to_string()))?;
        Ok(summary.to_string())
    }

    async fn compact_records_internal(
        &self,
        session: &SessionData,
        model_id: &str,
        records: &[MessageRecord],
        focus: Option<&str>,
    ) -> BotResult<CompactionResult> {
        let (prev_summary, tail) = Self::slice_after_latest_summary(records);
        let tokens_before: usize = prev_summary
            .map(|s| estimate_tokens(&s.content))
            .unwrap_or(0)
            + tail
                .iter()
                .map(|r| estimate_tokens(&r.content))
                .sum::<usize>();

        if tail.len() <= 2 {
            return Ok(CompactionResult {
                messages_compacted: 0,
                tokens_before,
                tokens_after: tokens_before,
                summary_preview: "Conversation is already compact.".to_string(),
            });
        }

        // Keep the newest messages up to COMPACTION_KEEP_RECENT_TOKENS (at least 2 messages).
        let mut kept_tokens = 0usize;
        let mut split_idx = tail.len().saturating_sub(2);
        for (idx, rec) in tail.iter().enumerate().rev() {
            let t = estimate_tokens(&rec.content);
            if tail.len() - idx > 2 && kept_tokens + t > COMPACTION_KEEP_RECENT_TOKENS {
                split_idx = idx + 1;
                break;
            }
            kept_tokens += t;
            if idx == 0 {
                split_idx = 0;
            }
        }
        if split_idx == 0 {
            split_idx = tail.len().saturating_sub(2).max(1);
        }

        let older = &tail[..split_idx];
        if older.is_empty() {
            return Ok(CompactionResult {
                messages_compacted: 0,
                tokens_before,
                tokens_after: tokens_before,
                summary_preview: "Nothing older to compact.".to_string(),
            });
        }

        let cutoff_id = older.last().map(|r| r.id).unwrap_or(0);
        let mut transcript = String::new();
        if let Some(prev) = prev_summary {
            transcript.push_str("[Previous Summary]\n");
            transcript.push_str(&prev.content);
            transcript.push_str("\n\n");
        }
        for rec in older {
            let who = rec.author_name.as_deref().unwrap_or(rec.role.as_str());
            transcript.push_str(&format!("[{}]: {}\n", who, rec.content));
        }

        let summary_text = self
            .summarize_with_magpie(model_id, &transcript, focus)
            .await?;
        let meta = serde_json::json!({ "compacted_up_to_id": cutoff_id }).to_string();
        self.db
            .append_message(NewMessage {
                channel_id: session.channel_id,
                chat_id: &session.chat_id,
                role: "summary",
                author_name: Some("compactor"),
                content: &summary_text,
                reasoning: None,
                tool_calls_json: Some(&meta),
                attachments_json: None,
                discord_message_id: None,
                created_at: None,
            })
            .await?;

        let tokens_after = estimate_tokens(&summary_text) + kept_tokens;
        let preview: String = summary_text.chars().take(400).collect();
        Ok(CompactionResult {
            messages_compacted: older.len(),
            tokens_before,
            tokens_after,
            summary_preview: preview,
        })
    }

    async fn load_rig_history_with_budget(
        &self,
        session: &SessionData,
        model_id: &str,
        preamble_tokens: usize,
        prompt_tokens: usize,
    ) -> BotResult<Vec<Message>> {
        let mut records = self.fetch_session_records(session).await?;
        let context_window = self.resolve_context_window(model_id).await;
        let threshold = ((context_window as f64) * COMPACTION_TRIGGER_RATIO) as usize;

        let (summary_opt, tail) = Self::slice_after_latest_summary(&records);
        let history_tokens: usize = summary_opt
            .map(|s| estimate_tokens(&s.content))
            .unwrap_or(0)
            + tail
                .iter()
                .map(|r| estimate_tokens(&r.content))
                .sum::<usize>();
        let total = preamble_tokens + history_tokens + prompt_tokens;

        if total >= threshold && tail.len() > 4 {
            if let Err(e) = self
                .compact_records_internal(session, model_id, &records, None)
                .await
            {
                warn!("Auto-compaction failed (falling back to truncation): {}", e);
            } else if let Ok(refreshed) = self.fetch_session_records(session).await {
                records = refreshed;
            }
        }

        let (summary_opt, tail) = Self::slice_after_latest_summary(&records);
        let budget_for_history =
            context_window.saturating_sub(preamble_tokens + prompt_tokens + 4_096);
        let summary_tokens = summary_opt
            .map(|s| estimate_tokens(&s.content))
            .unwrap_or(0);
        let mut remaining = budget_for_history.saturating_sub(summary_tokens);

        let mut kept_tail: Vec<&MessageRecord> = Vec::new();
        for (idx, rec) in tail.iter().enumerate().rev() {
            let t = estimate_tokens(&rec.content);
            // Always keep at least the latest turn; otherwise truncate oldest-first.
            if idx + 1 == tail.len() || t <= remaining {
                remaining = remaining.saturating_sub(t);
                kept_tail.push(rec);
            } else {
                break;
            }
        }
        kept_tail.reverse();

        let mut out = Vec::new();
        if let Some(summary) = summary_opt {
            if let Some(msg) = Self::record_to_rig_message(summary) {
                out.push(msg);
            }
        }
        for rec in kept_tail {
            if let Some(msg) = Self::record_to_rig_message(rec) {
                out.push(msg);
            }
        }
        Ok(out)
    }

    async fn build_system_preamble(
        &self,
        session: &SessionData,
        _prompt: &str,
        workspace_root: &std::path::Path,
        has_workspace: bool,
    ) -> String {
        let now_secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as i64;
        let utc_str = serenity::model::Timestamp::from_unix_timestamp(now_secs)
            .map(|t| t.to_string())
            .unwrap_or_else(|_| now_secs.to_string());
        let ist_str = serenity::model::Timestamp::from_unix_timestamp(now_secs + 19_800)
            .map(|t| t.to_string().replace('Z', "+05:30"))
            .unwrap_or_else(|_| String::new());
        let time_line = format!(
            "Current Time: {} UTC ({} IST, unix: {})",
            utc_str, ist_str, now_secs
        );
        let side_chat_line = if session.kind == "side" {
            let parent_ch = session
                .parent_channel_id
                .map(|id| format!("<#{}> ({})", id, id))
                .unwrap_or_else(|| "unknown".to_string());
            let parent_sid = session.parent_chat_id.as_deref().unwrap_or("unknown");
            format!(
                "\nSession Kind: **Side chat thread** (forked from parent channel {}, parent session `{}`). You have the parent channel's conversation context above; keep your focus on this side-chat thread without polluting the main channel.",
                parent_ch, parent_sid
            )
        } else {
            String::new()
        };
        let discord_context = match session.guild_id {
            Some(gid) => format!(
                "Discord Guild ID: {}\nDiscord Channel ID: {}\n{}{}",
                gid, session.channel_id, time_line, side_chat_line
            ),
            None => format!(
                "Discord Channel ID: {}\n{}{}",
                session.channel_id, time_line, side_chat_line
            ),
        };
        let base_prompt = if has_workspace {
            format!(
                "You are Sidnorez, an engineering assistant running inside Discord as a bot.\n\
                 Workspace directory: {}\n\
                 Session ID: {}\n\
                 {}\n\
                 Guidelines:\n\
                 - Use read_file, list_dir, and grep to inspect the workspace before making assumptions.\n\
                 - write_file, edit_file, copy_file, delete_file, workspace_organise, and shell_exec respect the channel's `/permissions` mode (ask, auto_allow, or yolo); keep arguments accurate and concise.\n\
                 - NEVER simulate, fabricate, or pretend to execute file edits, web searches, or Discord actions in plain text. Always invoke the actual tools.\n\
                 - When tagging/pinging any Discord user, write `<@USER_ID>` (look up unknown names with `discord_find_user`).\n\
                 - Format tabular data as clean Discord bullet cards (e.g. `> **Item**\\n> • Key: Value`).",
                workspace_root.display(),
                session.chat_id,
                discord_context
            )
        } else {
            format!(
                "You are Sidnorez, a helpful AI assistant running inside Discord as a bot.\n\
                 Session ID: {}\n\
                 {}\n\
                 Guidelines:\n\
                 - Respond naturally and concisely like a real Discord teammate.\n\
                 - NEVER simulate, fabricate, or pretend to run web searches or Discord actions in plain text. Always invoke the actual tools.\n\
                 - NEVER output internal thinking/scratchpad lines prefixed with `-#` in your visible reply.\n\
                 - When tagging/pinging any Discord user, write `<@USER_ID>` (look up unknown names with `discord_find_user`).\n\
                 - Discord does not render markdown pipe tables (`| col | col |`). Format tabular data as clean bullet cards (e.g. `> **Item**\\n> • Key: Value`).",
                session.chat_id, discord_context
            )
        };
        let mut sections = vec![base_prompt];

        sections.push(
            "## Native & On-Demand Tools\n\
             Always loaded:\n\
             - `manual`: Search Sidnorez's own documentation (`AGENTS.md`, `README.md`, `GEMINI.md`, `changes.md`) before guessing how commands/features work.\n\
             - `search_history`: Full-text search (`messages_fts`) across ALL past Discord channels/sessions/threads.\n\
             - `send_file`: Upload a local file (< 20 MiB) directly to the current Discord channel.\n\
             - **magpie-memory**: `memory_search`, `memory_save`, `memory_forget`, `memory_context` (cross-agent persistent memory).\n\
             \n\
             On-demand MCP servers (call `use_server(server=\"...\")` to load their tools when needed):\n\
             - `chrome-devtools`: Real Chromium web browser automation (`navigate_page`, `click`, `fill`, `take_screenshot`, `take_snapshot`, `evaluate_script`, `list_pages`, `new_page`, etc.) sharing the `/browser` tab session and persistent profile.\n\
             - `magpie-web-search`: Live `web_search` and `web_fetch`.\n\
             - `magpie-image`: `generate_image`, `generate_video`, `generation_result`.\n\
             - `sidnorez-discord-control`: Discord guild/channel/member tools (`discord_find_user`, `discord_update_member_nickname`, `discord_update_bot_profile`, `discord_send_dm`, `discord_open_localhost_preview`, `discord_create_automation`, `discord_list_automations`, `discord_cancel_automation`, etc.).\n\
             **Scheduling / Events Rule:** To create, list, or cancel a scheduled reminder, recurring task, or Discord Scheduled Event, ALWAYS call `discord_create_automation` / `discord_list_automations` / `discord_cancel_automation` directly using the exact `Discord Channel ID` and `Discord Guild ID` above. NEVER load an `automation` skill and NEVER claim a schedule was created without observing `automation_id` in the tool response."
                .to_string(),
        );

        // Multi-user Discord environment & participant roster
        let mut discord_env = String::from(
            "## Discord Environment, Bot Identity & Participants\n\
             You are participating in a multi-user Discord chat. Multiple people can speak in the same channel.\n\
             **CRITICAL IDENTITY RULE:** Each inbound message starts with the HUMAN speaker's identity: `Display Name (@username, id: user_id)`. \
             Any entry tagged `[Bot]` in the member roster below is **YOU (the bot)** — if you have a server nickname (e.g. from `discord_update_bot_nickname`), that nickname is **YOUR** bot nickname, NEVER the human user's nickname!",
        );
        if let Some(gid) = session.guild_id {
            if let Ok(Some(ginfo)) = self.db.get_guild_info(gid).await {
                discord_env.push_str(&format!(
                    "\n- **Server:** {} (ID: {}, Owner ID: {})",
                    ginfo.name, ginfo.guild_id, ginfo.owner_id
                ));
                if let Some(ref desc) = ginfo.description {
                    if !desc.trim().is_empty() {
                        discord_env
                            .push_str(&format!("\n- **Server Description:** {}", desc.trim()));
                    }
                }
            }
            if let Ok(members) = self.db.list_guild_members(gid).await {
                if !members.is_empty() {
                    discord_env.push_str("\n- **Known Server / Channel Members:**");
                    for m in members.iter().take(40) {
                        discord_env.push_str(&format!("\n  - {}", m.format_identity()));
                    }
                }
            }
        }
        sections.push(discord_env);

        if let Some(ref handoff) = session.handoff_context {
            if !handoff.trim().is_empty() {
                sections.push(format!("## Handoff Context\n{}", handoff.trim()));
            }
        }

        // Progressive SKILL.md catalog (summary only; full body via skill_read)
        if let Ok(skills) = self.db.list_skills(MAX_SKILLS_CONTEXT).await {
            if !skills.is_empty() {
                let disabled: HashSet<String> = self
                    .db
                    .list_channel_skills(session.channel_id)
                    .await
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|(_, enabled)| !*enabled)
                    .map(|(name, _)| name)
                    .collect();

                let mut lines = Vec::new();
                let mut skill_tokens = 0usize;
                for s in skills.into_iter().filter(|s| !disabled.contains(&s.name)) {
                    let line = if s.description.trim().is_empty() {
                        format!("- `{}`", s.name)
                    } else {
                        format!("- `{}`: {}", s.name, s.description.trim())
                    };
                    let t = estimate_tokens(&line);
                    if skill_tokens + t > MAX_SKILLS_PREAMBLE_TOKENS {
                        break;
                    }
                    skill_tokens += t;
                    lines.push(line);
                }

                if !lines.is_empty() {
                    sections.push(format!(
                        "## Available Skills (call `skill_read` to load full instructions)\n{}",
                        lines.join("\n")
                    ));
                }
            }
        }

        sections.join("\n\n")
    }

    fn available_optional_mcp_servers(&self) -> Vec<AvailableMcpServer> {
        self.mcp_endpoints
            .iter()
            .filter(|e| !e.always_loaded)
            .map(|e| AvailableMcpServer {
                name: e.name.clone(),
                description: e.description.clone(),
            })
            .collect()
    }

    fn enabled_mcp_snapshot(&self, channel_id: u64) -> HashSet<String> {
        self.enabled_mcp_by_channel
            .lock()
            .ok()
            .and_then(|g| g.get(&channel_id).cloned())
            .unwrap_or_default()
    }

    async fn connect_mcp_tools_for_channel(
        &self,
        channel_id: u64,
    ) -> (Vec<rig_core::tool::DynamicTool>, HashSet<String>) {
        const NATIVE_TOOL_NAMES: &[&str] = &[
            "read_file",
            "list_dir",
            "grep",
            "write_file",
            "edit_file",
            "copy_file",
            "delete_file",
            "send_file",
            "workspace_organise",
            "shell_exec",
            "skill_read",
            "manual",
            "search_history",
            "use_server",
        ];
        let enabled_optional = self.enabled_mcp_snapshot(channel_id);
        let mut dynamic_tools = Vec::new();
        for endpoint in &self.mcp_endpoints {
            if !endpoint.always_loaded && !enabled_optional.contains(&endpoint.name) {
                continue;
            }
            if endpoint.name == "chrome-devtools" {
                if let Some(ref browser) = self.browser {
                    if let Err(e) = browser.ensure_started().await {
                        warn!(
                            "Failed to auto-start browser before connecting chrome-devtools MCP: {}",
                            e
                        );
                    }
                }
            }
            let target_desc = endpoint.display_target();
            match connect_mcp_endpoint(endpoint).await {
                Ok(conn) => match conn.tools().await {
                    Ok(mcp_tools) => {
                        let mut registered_names = Vec::new();
                        for t in mcp_tools {
                            let tname = t.name().to_string();
                            if NATIVE_TOOL_NAMES.contains(&tname.as_str()) {
                                continue;
                            }
                            match rig_core::tool::DynamicTool::try_from(t) {
                                Ok(dt) => {
                                    registered_names.push(tname);
                                    dynamic_tools.push(dt);
                                }
                                Err(e) => {
                                    warn!(
                                        "Failed to convert MCP tool '{}' from '{}': {}",
                                        tname, target_desc, e
                                    );
                                }
                            }
                        }
                        tracing::info!(
                            "Loaded {} MCP tool(s) from '{}': {:?}",
                            registered_names.len(),
                            target_desc,
                            registered_names
                        );
                    }
                    Err(e) => {
                        warn!(
                            "Failed to list tools from MCP endpoint '{}': {}",
                            target_desc, e
                        );
                    }
                },
                Err(e) => {
                    warn!("Failed to connect to MCP endpoint '{}': {}", target_desc, e);
                }
            }
        }
        (dynamic_tools, enabled_optional)
    }

    async fn execute_turn_internal(
        &self,
        session: &SessionData,
        prompt: &str,
        event_tx: mpsc::Sender<AgentEvent>,
        scoped_read_only: Option<bool>,
    ) -> BotResult<AgentTurnOutput> {
        let is_scoped = scoped_read_only.is_some();
        let read_only_only = scoped_read_only.unwrap_or(false);

        let cancel_token = CancellationToken::new();
        let _guard = if !is_scoped {
            let turn_id = NEXT_TURN_ID.fetch_add(1, Ordering::Relaxed);
            let mut guard = self
                .active_cancellations
                .lock()
                .map_err(|e| BotError::Rig(format!("Cancellation lock poisoned: {}", e)))?;
            if let Some((_, prev)) =
                guard.insert(session.channel_id, (turn_id, cancel_token.clone()))
            {
                prev.cancel();
            }
            Some(CancellationGuard {
                map: Arc::clone(&self.active_cancellations),
                channel_id: session.channel_id,
                turn_id,
            })
        } else {
            None
        };

        let model_id = self.resolve_model_id(session).await?;
        let has_workspace =
            session.origin == SessionOrigin::Spawn || !session.project_dir.trim().is_empty();
        let workspace_root = if session.project_dir.trim().is_empty() {
            std::env::current_dir()?
        } else {
            PathBuf::from(&session.project_dir)
        };

        let headers = self.magpie.caller_headers(
            has_workspace
                .then(|| workspace_root.to_string_lossy().into_owned())
                .as_deref(),
            Some(&session.chat_id),
            session.effort.as_deref(),
        );
        let transport = MagpieHttpTransport::new(headers);
        let openai = OpenAIConfig::new(self.magpie.api_key().unwrap_or("magpie-local"))
            .with_base_url(self.magpie.base_url())
            .with_route(Route::Chat)
            .connect(transport);

        let preamble = self
            .build_system_preamble(session, prompt, &workspace_root, has_workspace)
            .await;
        let preamble_tokens = estimate_tokens(&preamble);

        let mut history = if is_scoped {
            // Scoped subagent inherits parent session summary (if any) rather than full history.
            let records = self
                .fetch_session_records(session)
                .await
                .unwrap_or_default();
            let (summary_opt, _) = Self::slice_after_latest_summary(&records);
            summary_opt
                .and_then(Self::record_to_rig_message)
                .into_iter()
                .collect()
        } else {
            self.load_rig_history_with_budget(
                session,
                &model_id,
                preamble_tokens,
                estimate_tokens(prompt),
            )
            .await?
        };

        let mut tool_ctx =
            ToolExecutionContext::new(&workspace_root, session.channel_id, self.db.clone())
                .with_approval_timeout(self.approval_timeout);
        if let Some(ref bridge) = self.bridge {
            tool_ctx = tool_ctx.with_bridge(bridge.clone());
        }
        if let Some(ref http) = self.http {
            tool_ctx = tool_ctx.with_http(Arc::clone(http));
        }
        if let Some(ref hook) = self.approval_hook {
            tool_ctx = tool_ctx.with_approval_hook(Arc::clone(hook));
        }
        if let Some(ref tx) = self.dashboard_events {
            tool_ctx = tool_ctx.with_dashboard_events(tx.clone());
        }
        if let Some(ref decision) = self.decision {
            tool_ctx = tool_ctx.with_decision(decision.clone());
        }

        let optional_servers = self.available_optional_mcp_servers();
        let mut reply_buf = String::new();
        let mut reasoning_buf = String::new();
        let mut tool_calls: Vec<RecordedToolCall> = Vec::new();
        let mut pending_args: HashMap<String, String> = HashMap::new();
        let mut current_prompt = prompt.to_string();

        'reload: for reload_round in 0..3 {
            let model = openai.completion(&model_id);
            let mut builder = AgentBuilder::new(model)
                .name(if is_scoped {
                    "sidnorez-crab"
                } else {
                    "sidnorez-agent"
                })
                .preamble(preamble.clone())
                .default_max_turns(DEFAULT_MAX_AGENT_TURNS);

            if has_workspace {
                builder = builder
                    .tool(ReadFileTool::new(tool_ctx.clone()))
                    .tool(ListDirTool::new(tool_ctx.clone()))
                    .tool(GrepTool::new(tool_ctx.clone()));
                if !read_only_only {
                    builder = builder
                        .tool(WriteFileTool::new(tool_ctx.clone()))
                        .tool(EditFileTool::new(tool_ctx.clone()))
                        .tool(CopyFileTool::new(tool_ctx.clone()))
                        .tool(DeleteFileTool::new(tool_ctx.clone()))
                        .tool(WorkspaceOrganiseTool::new(tool_ctx.clone()))
                        .tool(ShellExecTool::new(tool_ctx.clone()));
                }
            }

            builder = builder
                .tool(SkillReadTool::new(tool_ctx.clone()))
                .tool(ManualTool::new())
                .tool(SearchHistoryTool::new(self.db.clone()))
                .tool(UseServerTool::new(
                    session.channel_id,
                    optional_servers.clone(),
                    Arc::clone(&self.enabled_mcp_by_channel),
                ));
            if !is_scoped {
                builder = builder.tool(SendFileTool::new(tool_ctx.clone()));
            }

            let (mcp_tools, loaded_mcp_set) =
                self.connect_mcp_tools_for_channel(session.channel_id).await;
            if !mcp_tools.is_empty() {
                builder = builder.dynamic_tools(mcp_tools);
            }

            let agent = builder.build();
            let mut needs_mcp_reload = false;

            'attempt: for attempt in 0..2 {
                let mut stream: Pin<Box<_>> = agent
                    .prompt(&current_prompt)
                    .history(history.clone())
                    .stream();

                loop {
                    tokio::select! {
                        biased;
                        _ = cancel_token.cancelled() => {
                            let _ = event_tx.send(AgentEvent::StatusNote("Interrupted".to_string())).await;
                            return Err(BotError::Rig("Turn interrupted by user".to_string()));
                        }
                        maybe_item = stream.next() => {
                            let Some(item_res) = maybe_item else {
                                break 'attempt;
                            };
                            let item = match item_res {
                                Ok(i) => i,
                                Err(e) => {
                                    let msg = e.to_string();
                                    let transient_decode = attempt == 0
                                        && reply_buf.is_empty()
                                        && tool_calls.is_empty()
                                        && (msg.contains("error decoding response body")
                                            || msg.contains("error reading a body from connection"));
                                    if transient_decode {
                                        warn!(
                                            "Transient upstream decode error on attempt 1 ({}); retrying once in 600ms",
                                            msg
                                        );
                                        reasoning_buf.clear();
                                        tokio::time::sleep(Duration::from_millis(600)).await;
                                        continue 'attempt;
                                    }
                                    return Err(BotError::Rig(format!("Rig agent error: {}", msg)));
                                }
                            };
                            match item {
                                MultiTurnStreamItem::StreamAssistantItem(Item::Event(ev)) => match ev {
                                    StreamEvent::Text { text, .. } => {
                                        if !text.is_empty() {
                                            reply_buf.push_str(&text);
                                            let _ = event_tx.send(AgentEvent::TextDelta(text)).await;
                                        }
                                    }
                                    StreamEvent::Reasoning { text, .. } => {
                                        if !text.is_empty() {
                                            reasoning_buf.push_str(&text);
                                            let _ = event_tx.send(AgentEvent::ReasoningDelta(text)).await;
                                        }
                                    }
                                    StreamEvent::End {
                                        content: AssistantContent::Text(t),
                                        ..
                                    } if reply_buf.is_empty() && !t.text.is_empty() => {
                                        reply_buf.push_str(&t.text);
                                        let _ = event_tx.send(AgentEvent::TextDelta(t.text)).await;
                                    }
                                    _ => {}
                                },
                                MultiTurnStreamItem::ToolExecutionStarted { tool_call } => {
                                    let call_id = tool_call.id.to_string();
                                    let name = tool_call.function.name.to_string();
                                    let args_preview: String = serde_json::to_string(&tool_call.function.arguments)
                                        .unwrap_or_default()
                                        .chars()
                                        .take(200)
                                        .collect();
                                    pending_args.insert(call_id.clone(), args_preview.clone());
                                    let _ = event_tx
                                        .send(AgentEvent::ToolCallStarted {
                                            call_id,
                                            name,
                                            args_preview,
                                        })
                                        .await;
                                }
                                MultiTurnStreamItem::ToolResult { tool_result } => {
                                    if !reasoning_buf.is_empty() && !reasoning_buf.ends_with('\n') {
                                        reasoning_buf.push_str("\n\n");
                                    }
                                    if !reply_buf.is_empty() && !reply_buf.ends_with('\n') {
                                        reply_buf.push_str("\n\n");
                                    }
                                    let call_id = tool_result.call.to_string();
                                    let name = tool_result.name.to_string();
                                    let ok = !tool_result.is_error;
                                    let summary = summarize_tool_result(&tool_result.content);
                                    let args_preview = pending_args.remove(&call_id).unwrap_or_default();
                                    tool_calls.push(RecordedToolCall {
                                        call_id: call_id.clone(),
                                        name: name.clone(),
                                        args_preview,
                                        ok,
                                        summary: summary.clone(),
                                    });
                                    let is_use_server = name == "use_server";
                                    let _ = event_tx
                                        .send(AgentEvent::ToolCallFinished {
                                            call_id,
                                            name,
                                            ok,
                                            summary,
                                        })
                                        .await;
                                    if is_use_server
                                        && ok
                                        && reload_round < 2
                                        && self.enabled_mcp_snapshot(session.channel_id) != loaded_mcp_set
                                    {
                                        needs_mcp_reload = true;
                                        break 'attempt;
                                    }
                                }
                                MultiTurnStreamItem::FinalResponse(resp) => {
                                    if reply_buf.is_empty() {
                                        reply_buf = resp.output();
                                    }
                                    break 'attempt;
                                }
                                _ => {}
                            }
                        }
                    }
                }
            }

            if needs_mcp_reload {
                history.push(Message::user(current_prompt.clone()));
                history.push(Message::assistant(
                    "Enabled the requested MCP server tools for this channel.",
                ));
                current_prompt = format!(
                    "The requested MCP server tools are now loaded and active. Continue completing the original request:\n{}",
                    prompt
                );
                continue 'reload;
            }
            break 'reload;
        }

        Ok(AgentTurnOutput {
            reply: reply_buf,
            reasoning: (!reasoning_buf.is_empty()).then_some(reasoning_buf),
            tool_calls,
        })
    }
}

async fn connect_mcp_endpoint(
    endpoint: &McpEndpointConfig,
) -> Result<rig_rmcp::McpConnection, String> {
    use rig_rmcp::rmcp::ServiceExt;
    match &endpoint.transport {
        McpTransportKind::StreamableHttp { url, bearer_token } => {
            use rig_rmcp::rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
            use rig_rmcp::rmcp::transport::StreamableHttpClientTransport;

            let mut cfg = StreamableHttpClientTransportConfig::with_uri(url.as_str());
            if let Some(ref token) = bearer_token {
                cfg = cfg.auth_header(token.clone());
            }
            let transport = StreamableHttpClientTransport::from_config(cfg);
            let client = rig_rmcp::client_config("sidnorez", "2.0.0")
                .serve(transport)
                .await
                .map_err(|e| e.to_string())?;
            Ok(rig_rmcp::McpConnection::new(client))
        }
        McpTransportKind::Stdio { command, args } => {
            use rig_rmcp::rmcp::transport::TokioChildProcess;

            let cmd = if command_exists_in_path(command) {
                let mut c = tokio::process::Command::new(command);
                c.args(args);
                c
            } else if command == "chrome-devtools-mcp" && command_exists_in_path("npx") {
                let mut c = tokio::process::Command::new("npx");
                c.arg("-y").arg("chrome-devtools-mcp@latest").args(args);
                c
            } else {
                let mut c = tokio::process::Command::new(command);
                c.args(args);
                c
            };
            let transport = TokioChildProcess::new(cmd).map_err(|e| e.to_string())?;
            let client = rig_rmcp::client_config("sidnorez", "2.0.0")
                .serve(transport)
                .await
                .map_err(|e| e.to_string())?;
            Ok(rig_rmcp::McpConnection::new(client))
        }
    }
}

fn command_exists_in_path(bin: &str) -> bool {
    if std::path::Path::new(bin).is_file() {
        return true;
    }
    let Some(path_var) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path_var).any(|d| d.join(bin).is_file())
}

#[async_trait::async_trait]
impl AgentBackend for RigNativeBackend {
    fn backend_id(&self) -> &str {
        "rig"
    }

    async fn list_harnesses(&self) -> BotResult<Vec<HarnessInfo>> {
        let healthy = self.magpie.health_check().await;
        Ok(vec![HarnessInfo {
            id: "rig".to_string(),
            name: "Native Rust OS (Magpie)".to_string(),
            available: true,
            connected: healthy,
            installed: true,
            signed_in: Some(healthy),
            reasoning_levels: vec!["low".to_string(), "medium".to_string(), "high".to_string()],
            access_modes: vec!["workspace".to_string()],
        }])
    }

    async fn list_models(&self, _harness: &str) -> BotResult<Vec<ModelInfo>> {
        self.magpie.list_models().await
    }

    async fn create_session(&self, spec: &SessionSpec) -> BotResult<BackendSessionHandle> {
        if spec.origin == SessionOrigin::Spawn && !spec.project_dir.trim().is_empty() {
            let dir = PathBuf::from(&spec.project_dir);
            if !dir.exists() {
                std::fs::create_dir_all(&dir)?;
            }
        }
        Ok(BackendSessionHandle {
            chat_id: format!("rig-{}", Uuid::new_v4()),
            backend: self.backend_id().to_string(),
        })
    }

    async fn fork_side_session(
        &self,
        _parent: &SessionData,
        _title: &str,
    ) -> BotResult<BackendSessionHandle> {
        Ok(BackendSessionHandle {
            chat_id: format!("rig-side-{}", Uuid::new_v4()),
            backend: self.backend_id().to_string(),
        })
    }

    async fn send_turn(
        &self,
        session: &SessionData,
        prompt: &str,
        event_tx: mpsc::Sender<AgentEvent>,
    ) -> BotResult<AgentTurnOutput> {
        self.execute_turn_internal(session, prompt, event_tx, None)
            .await
    }

    async fn send_scoped_turn(
        &self,
        session: &SessionData,
        prompt: &str,
        read_only_only: bool,
        event_tx: mpsc::Sender<AgentEvent>,
    ) -> BotResult<AgentTurnOutput> {
        self.execute_turn_internal(session, prompt, event_tx, Some(read_only_only))
            .await
    }

    async fn compact_session(
        &self,
        session: &SessionData,
        focus: Option<&str>,
    ) -> BotResult<CompactionResult> {
        let model_id = self.resolve_model_id(session).await?;
        let records = self.fetch_session_records(session).await?;
        self.compact_records_internal(session, &model_id, &records, focus)
            .await
    }

    async fn inspect_context(&self, session: &SessionData) -> BotResult<ContextStats> {
        let model_id = self.resolve_model_id(session).await?;
        let context_window = self.resolve_context_window(&model_id).await;
        let threshold_tokens = ((context_window as f64) * COMPACTION_TRIGGER_RATIO) as usize;
        let has_workspace =
            session.origin == SessionOrigin::Spawn || !session.project_dir.trim().is_empty();
        let workspace_root = if session.project_dir.trim().is_empty() {
            std::env::current_dir()?
        } else {
            PathBuf::from(&session.project_dir)
        };
        let preamble = self
            .build_system_preamble(session, "", &workspace_root, has_workspace)
            .await;
        let preamble_tokens = estimate_tokens(&preamble);
        let records = self.fetch_session_records(session).await?;
        let (summary_opt, tail) = Self::slice_after_latest_summary(&records);
        let history_tokens: usize = summary_opt
            .map(|s| estimate_tokens(&s.content))
            .unwrap_or(0)
            + tail
                .iter()
                .map(|r| estimate_tokens(&r.content))
                .sum::<usize>();
        Ok(ContextStats {
            model_id,
            context_window,
            threshold_tokens,
            preamble_tokens,
            history_tokens,
            total_tokens: preamble_tokens + history_tokens,
            history_messages: tail.len() + usize::from(summary_opt.is_some()),
            has_summary: summary_opt.is_some(),
        })
    }

    async fn interrupt(&self, session: &SessionData) -> BotResult<()> {
        let guard = self
            .active_cancellations
            .lock()
            .map_err(|e| BotError::Rig(format!("Cancellation lock poisoned: {}", e)))?;
        if let Some((_, token)) = guard.get(&session.channel_id) {
            token.cancel();
        }
        Ok(())
    }

    async fn archive(&self, _session: &SessionData, _archived: bool) -> BotResult<()> {
        Ok(())
    }

    async fn read_history(
        &self,
        session: &SessionData,
        limit: u32,
    ) -> BotResult<Vec<ChatMessageRecord>> {
        let mut records = self.db.get_chat_history(&session.chat_id, limit).await?;
        if records.is_empty() {
            records = self
                .db
                .get_channel_history(session.channel_id, limit, 0)
                .await?;
        }
        Ok(records
            .into_iter()
            .map(|r| {
                let tool_calls = r
                    .tool_calls_json
                    .as_deref()
                    .and_then(|raw| serde_json::from_str::<Vec<RecordedToolCall>>(raw).ok())
                    .unwrap_or_default();
                ChatMessageRecord {
                    role: r.role,
                    author_name: r.author_name,
                    content: r.content,
                    reasoning: r.reasoning,
                    tool_calls,
                    created_at: Some(r.created_at),
                }
            })
            .collect())
    }
}

fn summarize_tool_result(content: &[ToolResultContent]) -> String {
    let mut parts = Vec::new();
    for item in content {
        match item {
            ToolResultContent::Text(t) => parts.push(t.text.clone()),
            ToolResultContent::Json { value } => parts.push(value.to_string()),
            ToolResultContent::Image(_) => parts.push("[image]".to_string()),
        }
    }
    let joined = parts.join(" ");
    let mut out: String = joined.chars().take(200).collect();
    if joined.chars().count() > 200 {
        out.push_str("...");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::extract::State;
    use axum::http::HeaderMap as AxumHeaderMap;
    use axum::routing::{get, post};
    use axum::{Json, Router};
    use serde_json::{json, Value};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tempfile::TempDir;

    #[derive(Clone)]
    struct MockMagpieState {
        turn_count: Arc<AtomicUsize>,
        captured_headers: Arc<Mutex<Vec<HashMap<String, String>>>>,
        delay_ms: u64,
    }

    async fn mock_models() -> Json<Value> {
        Json(json!({
            "data": [
                {
                    "id": "mock-gpt",
                    "display_name": "Mock GPT",
                    "supported_reasoning_levels": ["low", "medium", "high"]
                }
            ]
        }))
    }

    async fn mock_chat_completions(
        State(state): State<MockMagpieState>,
        headers: AxumHeaderMap,
        Json(body): Json<Value>,
    ) -> axum::response::Response {
        use axum::response::IntoResponse;

        if state.delay_ms > 0 {
            tokio::time::sleep(Duration::from_millis(state.delay_ms)).await;
        }

        let mut hmap = HashMap::new();
        for (k, v) in &headers {
            if let Ok(s) = v.to_str() {
                hmap.insert(k.as_str().to_string(), s.to_string());
            }
        }
        state.captured_headers.lock().unwrap().push(hmap);

        let idx = state.turn_count.fetch_add(1, Ordering::SeqCst);

        let sse_body = if idx == 0 {
            let chunk1 = json!({
                "id": "chatcmpl-1",
                "object": "chat.completion.chunk",
                "created": 1700000000u64,
                "model": "mock-gpt",
                "choices": [{
                    "index": 0,
                    "delta": {
                        "role": "assistant",
                        "tool_calls": [{
                            "index": 0,
                            "id": "call_1",
                            "type": "function",
                            "function": {
                                "name": "read_file",
                                "arguments": "{\"path\":\"hello.txt\"}"
                            }
                        }]
                    },
                    "finish_reason": null
                }]
            });
            let chunk2 = json!({
                "id": "chatcmpl-1",
                "object": "chat.completion.chunk",
                "created": 1700000000u64,
                "model": "mock-gpt",
                "choices": [{
                    "index": 0,
                    "delta": {},
                    "finish_reason": "tool_calls"
                }]
            });
            format!("data: {chunk1}\n\ndata: {chunk2}\n\ndata: [DONE]\n\n")
        } else {
            let messages = body["messages"].as_array().unwrap();
            let saw_tool_result = messages.iter().any(|m| {
                m.get("role").and_then(|r| r.as_str()) == Some("tool")
                    && m.get("content")
                        .and_then(|c| c.as_str())
                        .unwrap_or("")
                        .contains("magic-42")
            });
            let reply = if saw_tool_result {
                "Verified magic-42 from hello.txt!"
            } else {
                "Missing tool result"
            };
            let chunk1 = json!({
                "id": "chatcmpl-2",
                "object": "chat.completion.chunk",
                "created": 1700000001u64,
                "model": "mock-gpt",
                "choices": [{
                    "index": 0,
                    "delta": {
                        "role": "assistant",
                        "content": reply
                    },
                    "finish_reason": null
                }]
            });
            let chunk2 = json!({
                "id": "chatcmpl-2",
                "object": "chat.completion.chunk",
                "created": 1700000001u64,
                "model": "mock-gpt",
                "choices": [{
                    "index": 0,
                    "delta": {},
                    "finish_reason": "stop"
                }]
            });
            format!("data: {chunk1}\n\ndata: {chunk2}\n\ndata: [DONE]\n\n")
        };

        (
            [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
            sse_body,
        )
            .into_response()
    }

    async fn spawn_mock_magpie(delay_ms: u64) -> (String, MockMagpieState) {
        let state = MockMagpieState {
            turn_count: Arc::new(AtomicUsize::new(0)),
            captured_headers: Arc::new(Mutex::new(Vec::new())),
            delay_ms,
        };
        let app = Router::new()
            .route("/v1/models", get(mock_models))
            .route("/v1/chat/completions", post(mock_chat_completions))
            .with_state(state.clone());

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        (format!("http://{}/v1", addr), state)
    }

    fn test_session(dir: &std::path::Path, channel_id: u64) -> SessionData {
        SessionData {
            chat_id: "rig-test-1".to_string(),
            kind: "chat".to_string(),
            parent_chat_id: None,
            channel_id,
            parent_channel_id: None,
            guild_id: None,
            title: "Test".to_string(),
            project_dir: dir.to_string_lossy().to_string(),
            harness: "rig".to_string(),
            model: Some("mock-gpt".to_string()),
            effort: Some("high".to_string()),
            created_at: 1,
            last_active_at: 1,
            origin: SessionOrigin::Spawn,
            is_closed: false,
            handoff_context: None,
        }
    }

    #[tokio::test]
    async fn test_rig_backend_tool_calling_loop_and_magpie_headers() {
        let tmp = TempDir::new().unwrap();
        std::fs::write(tmp.path().join("hello.txt"), "magic-42\n").unwrap();
        let db = DbStore::open_in_memory().unwrap();

        let (base_url, mock_state) = spawn_mock_magpie(0).await;
        let magpie = MagpieClient::new(base_url, None);
        let backend = RigNativeBackend::new(magpie, db);

        let harnesses = backend.list_harnesses().await.unwrap();
        assert_eq!(harnesses.len(), 1);
        assert_eq!(harnesses[0].id, "rig");
        assert!(harnesses[0].connected);

        let session = test_session(tmp.path(), 777);
        let (tx, mut rx) = mpsc::channel(32);
        let out = backend
            .send_turn(&session, "Read hello.txt", tx)
            .await
            .unwrap();

        assert_eq!(out.reply, "Verified magic-42 from hello.txt!");
        assert_eq!(out.tool_calls.len(), 1);
        assert_eq!(out.tool_calls[0].name, "read_file");
        assert!(out.tool_calls[0].ok);

        let mut events = Vec::new();
        while let Ok(ev) = rx.try_recv() {
            events.push(ev);
        }
        assert!(events
            .iter()
            .any(|e| matches!(e, AgentEvent::ToolCallStarted { name, .. } if name == "read_file")));
        assert!(events
            .iter()
            .any(|e| matches!(e, AgentEvent::ToolCallFinished { name, ok: true, .. } if name == "read_file")));

        let headers = mock_state.captured_headers.lock().unwrap();
        assert_eq!(headers.len(), 2);
        assert_eq!(
            headers[0].get("x-magpie-caller-agent").map(String::as_str),
            Some("sidnorez")
        );
        assert_eq!(
            headers[0].get("x-magpie-session").map(String::as_str),
            Some("rig-test-1")
        );
        assert_eq!(
            headers[0].get("x-magpie-effort").map(String::as_str),
            Some("high")
        );
    }

    #[tokio::test]
    async fn test_rig_backend_interrupt_cancels_in_flight_turn() {
        let tmp = TempDir::new().unwrap();
        let db = DbStore::open_in_memory().unwrap();
        let (base_url, _) = spawn_mock_magpie(5000).await;
        let magpie = MagpieClient::new(base_url, None);
        let backend = Arc::new(RigNativeBackend::new(magpie, db));
        let session = test_session(tmp.path(), 888);

        let b_clone = Arc::clone(&backend);
        let s_clone = session.clone();
        let handle = tokio::spawn(async move {
            let (tx, _rx) = mpsc::channel(16);
            b_clone.send_turn(&s_clone, "Slow task", tx).await
        });

        tokio::time::sleep(Duration::from_millis(80)).await;
        backend.interrupt(&session).await.unwrap();

        let res = tokio::time::timeout(Duration::from_secs(2), handle)
            .await
            .expect("interrupt should cancel promptly")
            .unwrap();
        assert!(res.is_err());
    }

    #[tokio::test]
    async fn test_rig_resolve_model_treats_default_as_unset_and_tag_excludes_workspace_tools() {
        let tmp = TempDir::new().unwrap();
        let db = DbStore::open_in_memory().unwrap();
        let (base_url, _) = spawn_mock_magpie(0).await;
        let magpie = MagpieClient::new(base_url, None);
        let backend = RigNativeBackend::new(magpie, db);

        let mut session = test_session(tmp.path(), 999);
        session.model = Some("default".to_string());
        let resolved = backend.resolve_model_id(&session).await.unwrap();
        assert_eq!(resolved, "mock-gpt");

        session.origin = SessionOrigin::Tag;
        session.project_dir = String::new();
        let preamble = backend
            .build_system_preamble(&session, "hello", tmp.path(), false)
            .await;
        assert!(!preamble.contains("Workspace directory:"));
        assert!(!preamble.contains("write_file, edit_file, and shell_exec"));
    }

    #[test]
    fn test_cancellation_guard_drop_does_not_remove_newer_turn() {
        let map: Arc<Mutex<HashMap<u64, (u64, CancellationToken)>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let channel_id = 42u64;

        let token1 = CancellationToken::new();
        let turn1 = NEXT_TURN_ID.fetch_add(1, Ordering::Relaxed);
        map.lock()
            .unwrap()
            .insert(channel_id, (turn1, token1.clone()));
        let guard1 = CancellationGuard {
            map: Arc::clone(&map),
            channel_id,
            turn_id: turn1,
        };

        let token2 = CancellationToken::new();
        let turn2 = NEXT_TURN_ID.fetch_add(1, Ordering::Relaxed);
        if let Some((_, prev)) = map
            .lock()
            .unwrap()
            .insert(channel_id, (turn2, token2.clone()))
        {
            prev.cancel();
        }
        let guard2 = CancellationGuard {
            map: Arc::clone(&map),
            channel_id,
            turn_id: turn2,
        };

        assert!(token1.is_cancelled());
        assert!(!token2.is_cancelled());

        // Dropping the older turn's guard must NOT remove the newer turn's token.
        drop(guard1);
        {
            let guard = map.lock().unwrap();
            let (stored_id, stored_token) = guard.get(&channel_id).expect("turn2 must remain");
            assert_eq!(*stored_id, turn2);
            assert!(!stored_token.is_cancelled());
        }

        // Dropping the newer turn's guard cleans up the entry.
        drop(guard2);
        assert!(!map.lock().unwrap().contains_key(&channel_id));
    }
}
