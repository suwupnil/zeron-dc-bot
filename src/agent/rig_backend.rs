use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::pin::Pin;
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
    CopyFileTool, DeleteFileTool, EditFileTool, GrepTool, ListDirTool, ReadFileTool,
    WorkspaceOrganiseTool, WriteFileTool,
};
use crate::agent::tools::shell::ShellExecTool;
use crate::agent::tools::skill_tools::SkillReadTool;
use crate::agent::tools::{ApprovalHook, ToolExecutionContext};
use crate::agent::{
    AgentBackend, AgentEvent, AgentTurnOutput, BackendSessionHandle, ChatMessageRecord,
    HarnessInfo, MagpieClient, ModelInfo, RecordedToolCall, SessionSpec,
};
use crate::bridge::InteractionBridge;
use crate::dashboard::DashboardEvent;
use crate::db::DbStore;
use crate::error::{BotError, BotResult};
use crate::state::{SessionData, SessionOrigin};

const MAX_HISTORY_TURNS: u32 = 20;
const MAX_SKILLS_CONTEXT: u32 = 40;
const DEFAULT_MAX_AGENT_TURNS: usize = 25;

/// Optional external Streamable HTTP MCP server endpoint for `rig-rmcp`.
#[derive(Debug, Clone)]
pub struct McpEndpointConfig {
    pub url: String,
    pub bearer_token: Option<String>,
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
    map: Arc<Mutex<HashMap<u64, CancellationToken>>>,
    channel_id: u64,
    token: CancellationToken,
}

impl Drop for CancellationGuard {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.map.lock() {
            if let Some(existing) = guard.get(&self.channel_id) {
                if existing.is_cancelled() == self.token.is_cancelled() {
                    guard.remove(&self.channel_id);
                }
            }
        }
    }
}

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
    mcp_endpoints: Vec<McpEndpointConfig>,
    active_cancellations: Arc<Mutex<HashMap<u64, CancellationToken>>>,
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
            mcp_endpoints: Vec::new(),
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

    pub fn with_mcp_endpoint(
        mut self,
        url: impl Into<String>,
        bearer_token: Option<String>,
    ) -> Self {
        self.mcp_endpoints.push(McpEndpointConfig {
            url: url.into(),
            bearer_token,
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

    async fn load_rig_history(&self, session: &SessionData) -> BotResult<Vec<Message>> {
        let mut records = self
            .db
            .get_chat_history(&session.chat_id, MAX_HISTORY_TURNS)
            .await?;

        if records.is_empty() {
            if let Some(ref parent_chat_id) = session.parent_chat_id {
                records = self
                    .db
                    .get_chat_history(parent_chat_id, MAX_HISTORY_TURNS)
                    .await?;
            }
        }

        if records.is_empty() && session.origin == SessionOrigin::Tag {
            records = self
                .db
                .get_channel_history(session.channel_id, MAX_HISTORY_TURNS, 0)
                .await?;
        }

        let mut out = Vec::new();
        for rec in records {
            let content = rec.content.trim();
            if content.is_empty() {
                continue;
            }
            match rec.role.as_str() {
                "assistant" => out.push(Message::assistant(content)),
                "user" => {
                    let text = match rec.author_name.as_deref().filter(|s| !s.is_empty()) {
                        Some(author) => format!("[{}]: {}", author, content),
                        None => content.to_string(),
                    };
                    out.push(Message::user(text));
                }
                _ => {}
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
        let discord_context = match session.guild_id {
            Some(gid) => format!(
                "Discord Guild ID: {}\nDiscord Channel ID: {}",
                gid, session.channel_id
            ),
            None => format!("Discord Channel ID: {}", session.channel_id),
        };
        let base_prompt = if has_workspace {
            format!(
                "You are Sidnorez, a native Rust AI engineering assistant running inside Discord.\n\
                 Workspace directory: {}\n\
                 Session ID: {}\n\
                 {}\n\
                 Guidelines:\n\
                 - Use read_file, list_dir, and grep to inspect the workspace before making assumptions.\n\
                 - write_file, edit_file, copy_file, delete_file, workspace_organise, and shell_exec respect the channel's `/permissions` mode (ask, auto_allow, or yolo); keep arguments accurate and concise.\n\
                 - NEVER simulate, fabricate, or pretend to execute file edits, web searches, or Discord actions in plain text. Always invoke the actual tools.\n\
                 - NEVER output internal thinking/scratchpad lines prefixed with `-#` in your visible reply.\n\
                 - When tagging/pinging any Discord user, write `<@USER_ID>` (look up unknown names with `discord_find_user`).\n\
                 - Format tabular data as clean Discord bullet cards (e.g. `> **Item**\\n> • Key: Value`).",
                workspace_root.display(),
                session.chat_id,
                discord_context
            )
        } else {
            format!(
                "You are Sidnorez, a helpful AI assistant running inside Discord.\n\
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
            "## Connected MCP Tools You Always Have Access To\n\
             You MUST remember you already have these live MCP servers loaded unless a tool call itself errors:\n\
             - **magpie-web-search**: `web_search` (live internet/GitHub lookup), `web_fetch` (read any web page by URL).\n\
             - **magpie-image**: `generate_image`, `generate_video`, `generation_result`.\n\
             - **magpie-memory**: `memory_search`, `memory_save`, `memory_forget`, `memory_context` (cross-agent persistent memory).\n\
             - **sidnorez-discord-control**:\n\
               • Self-identity: `discord_update_bot_profile` (change YOUR avatar/PFP from a local path or URL and/or global username), `discord_update_bot_nickname` (change YOUR nickname in a guild).\n\
               • Member & channel lookup: `discord_find_user` (fuzzy search members by name/nick), `discord_update_member_nickname` (change another member's nickname), `discord_list_members`, `discord_get_server_overview`, `discord_get_channel_info`, `discord_list_channels`, `discord_list_threads`.\n\
               • Messaging & DMs: `discord_send_message` (supports `<20MB` attachments & replies), `discord_send_file`, `discord_send_dm`, `discord_read_channel_messages`, `discord_read_dm_messages`, `discord_list_dm_contacts`, reactions, pins, edit/delete.\n\
               • Apps & Automations: `discord_open_localhost_preview` (open a VM localhost port in Discord Activity), `discord_create_automation`, `discord_list_automations`, `discord_cancel_automation`, `discord_create_scheduled_event`, `discord_list_scheduled_events`, `skills_list`, `skill_load`."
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

                let lines: Vec<String> = skills
                    .into_iter()
                    .filter(|s| !disabled.contains(&s.name))
                    .map(|s| {
                        if s.description.trim().is_empty() {
                            format!("- `{}`", s.name)
                        } else {
                            format!("- `{}`: {}", s.name, s.description.trim())
                        }
                    })
                    .collect();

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

    async fn connect_mcp_tools(&self) -> Vec<rig_core::tool::DynamicTool> {
        const NATIVE_TOOL_NAMES: &[&str] = &[
            "read_file",
            "list_dir",
            "grep",
            "write_file",
            "edit_file",
            "copy_file",
            "delete_file",
            "workspace_organise",
            "shell_exec",
            "skill_read",
        ];
        let mut dynamic_tools = Vec::new();
        for endpoint in &self.mcp_endpoints {
            match connect_streamable_http_mcp(endpoint).await {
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
                                        tname, endpoint.url, e
                                    );
                                }
                            }
                        }
                        tracing::info!(
                            "Loaded {} MCP tool(s) from '{}': {:?}",
                            registered_names.len(),
                            endpoint.url,
                            registered_names
                        );
                    }
                    Err(e) => {
                        warn!(
                            "Failed to list tools from MCP endpoint '{}': {}",
                            endpoint.url, e
                        );
                    }
                },
                Err(e) => {
                    warn!(
                        "Failed to connect to MCP endpoint '{}': {}",
                        endpoint.url, e
                    );
                }
            }
        }
        dynamic_tools
    }
}

async fn connect_streamable_http_mcp(
    endpoint: &McpEndpointConfig,
) -> Result<rig_rmcp::McpConnection, String> {
    use rig_rmcp::rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
    use rig_rmcp::rmcp::transport::StreamableHttpClientTransport;
    use rig_rmcp::rmcp::ServiceExt;

    let mut cfg = StreamableHttpClientTransportConfig::with_uri(endpoint.url.as_str());
    if let Some(ref token) = endpoint.bearer_token {
        cfg = cfg.auth_header(token.clone());
    }
    let transport = StreamableHttpClientTransport::from_config(cfg);
    let client = rig_rmcp::client_config("sidnorez", "2.0.0")
        .serve(transport)
        .await
        .map_err(|e| e.to_string())?;
    Ok(rig_rmcp::McpConnection::new(client))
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
        let cancel_token = CancellationToken::new();
        {
            let mut guard = self
                .active_cancellations
                .lock()
                .map_err(|e| BotError::Rig(format!("Cancellation lock poisoned: {}", e)))?;
            if let Some(prev) = guard.insert(session.channel_id, cancel_token.clone()) {
                prev.cancel();
            }
        }
        let _guard = CancellationGuard {
            map: Arc::clone(&self.active_cancellations),
            channel_id: session.channel_id,
            token: cancel_token.clone(),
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
        let model = openai.completion(&model_id);

        let history = self.load_rig_history(session).await?;
        let preamble = self
            .build_system_preamble(session, prompt, &workspace_root, has_workspace)
            .await;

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

        let mut builder = AgentBuilder::new(model)
            .name("sidnorez-agent")
            .preamble(preamble)
            .default_max_turns(DEFAULT_MAX_AGENT_TURNS);

        if has_workspace {
            builder = builder
                .tool(ReadFileTool::new(tool_ctx.clone()))
                .tool(ListDirTool::new(tool_ctx.clone()))
                .tool(GrepTool::new(tool_ctx.clone()))
                .tool(WriteFileTool::new(tool_ctx.clone()))
                .tool(EditFileTool::new(tool_ctx.clone()))
                .tool(CopyFileTool::new(tool_ctx.clone()))
                .tool(DeleteFileTool::new(tool_ctx.clone()))
                .tool(WorkspaceOrganiseTool::new(tool_ctx.clone()))
                .tool(ShellExecTool::new(tool_ctx.clone()));
        }

        builder = builder.tool(SkillReadTool::new(tool_ctx));

        let mcp_tools = self.connect_mcp_tools().await;
        if !mcp_tools.is_empty() {
            builder = builder.dynamic_tools(mcp_tools);
        }

        let agent = builder.build();
        let mut reply_buf = String::new();
        let mut reasoning_buf = String::new();
        let mut tool_calls: Vec<RecordedToolCall> = Vec::new();
        let mut pending_args: HashMap<String, String> = HashMap::new();

        'attempt: for attempt in 0..2 {
            let mut stream: Pin<Box<_>> = agent.prompt(prompt).history(history.clone()).stream();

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
                                let _ = event_tx
                                    .send(AgentEvent::ToolCallFinished {
                                        call_id,
                                        name,
                                        ok,
                                        summary,
                                    })
                                    .await;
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

        Ok(AgentTurnOutput {
            reply: reply_buf,
            reasoning: (!reasoning_buf.is_empty()).then_some(reasoning_buf),
            tool_calls,
        })
    }

    async fn interrupt(&self, session: &SessionData) -> BotResult<()> {
        let guard = self
            .active_cancellations
            .lock()
            .map_err(|e| BotError::Rig(format!("Cancellation lock poisoned: {}", e)))?;
        if let Some(token) = guard.get(&session.channel_id) {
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
}
