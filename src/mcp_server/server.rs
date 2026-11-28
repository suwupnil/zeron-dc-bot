use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, ContentBlock, Implementation, ServerCapabilities, ServerConfig};
use rmcp::{tool, tool_handler, tool_router, ErrorData as McpError, ServerHandler};
use serde_json::{json, Value};
use serenity::all::{
    AutoArchiveDuration, ChannelId, ChannelType, CreateChannel, CreateScheduledEvent, CreateThread,
    EditRole, ForumTag, GuildId, Http, MessageId, Permissions, RoleId, ScheduledEventType,
    Timestamp, UserId,
};
use tracing::warn;

use crate::bridge::{ApprovalDecision, InteractionBridge, ModalField};
use crate::db::DbStore;
use crate::discord::components_v2::{
    self, build_approval_card, build_modal_trigger_card, ActionRow, Button, ButtonStyle,
    ComponentV2, ComponentsV2Payload, Container, Separator, TextDisplay,
};
use crate::discord::formatter::MessageChunker;

use super::types::*;

/// Embedded `rmcp 3.12.0` MCP server exposing Discord Server Control, Memory/Skills,
/// Mid-Turn Modal Bridge, and Two-Tier Safety Rail approval tools.
#[derive(Clone)]
pub struct DiscordControlServer {
    http: Arc<Http>,
    bridge: InteractionBridge,
    db: DbStore,
    tool_router: ToolRouter<Self>,
    skip_discord_post: bool,
}

impl DiscordControlServer {
    pub fn new(http: Arc<Http>, bridge: InteractionBridge, db: DbStore) -> Self {
        Self {
            http,
            bridge,
            db,
            tool_router: Self::tool_router(),
            skip_discord_post: false,
        }
    }

    /// Skip posting Discord Components V2 cards over HTTP (for offline integration tests).
    pub fn with_skip_discord_post(mut self, skip: bool) -> Self {
        self.skip_discord_post = skip;
        self
    }

    pub fn bridge(&self) -> &InteractionBridge {
        &self.bridge
    }

    pub fn db(&self) -> &DbStore {
        &self.db
    }

    fn ok_json(val: Value) -> Result<CallToolResult, McpError> {
        let text = serde_json::to_string_pretty(&val)
            .map_err(|e| McpError::internal_error(format!("JSON encode failed: {e}"), None))?;
        Ok(CallToolResult::success(vec![ContentBlock::text(text)]))
    }

    fn err_text(msg: impl Into<String>) -> Result<CallToolResult, McpError> {
        Ok(CallToolResult::error(vec![ContentBlock::text(msg.into())]))
    }

    async fn acquire_approval(
        &self,
        channel_id: u64,
        authorized_user_id: Option<u64>,
        tool_name: &str,
        summary: &str,
        details: Option<String>,
        ttl_secs: Option<u64>,
    ) -> Result<(String, ApprovalDecision), McpError> {
        let ttl = ttl_secs.map(Duration::from_secs);
        let (req, rx) = self
            .bridge
            .register_approval(
                channel_id,
                authorized_user_id,
                tool_name,
                summary,
                details,
                ttl,
            )
            .await;

        let mut posted_msg_id: Option<u64> = None;
        if !self.skip_discord_post {
            let payload = build_approval_card(&req, None);
            match components_v2::send_v2_message(&self.http, ChannelId::new(channel_id), &payload)
                .await
            {
                Ok(msg) => {
                    let mid = msg.id.get();
                    posted_msg_id = Some(mid);
                    self.bridge.set_approval_message_id(&req.id, mid).await;
                }
                Err(e) => {
                    self.bridge.cancel_approval(&req.id).await;
                    return Err(McpError::internal_error(
                        format!(
                            "Failed to post approval card to Discord channel {channel_id}: {e}"
                        ),
                        None,
                    ));
                }
            }
        }

        let decision = self.bridge.await_approval(&req.id, rx, ttl).await;

        if let Some(mid) = posted_msg_id {
            let updated_payload = build_approval_card(&req, Some(&decision));
            if let Err(e) = components_v2::edit_v2_message(
                &self.http,
                ChannelId::new(channel_id),
                MessageId::new(mid),
                &updated_payload,
            )
            .await
            {
                warn!(
                    "Failed to update approval card message {} in channel {}: {}",
                    mid, channel_id, e
                );
            }
        }

        Ok((req.id, decision))
    }

    fn format_denial(request_id: &str, decision: &ApprovalDecision) -> ApprovalOutcome {
        match decision {
            ApprovalDecision::Approved { resolved_by } => ApprovalOutcome {
                status: "approved".to_string(),
                request_id: request_id.to_string(),
                approved: true,
                resolved_by: Some(*resolved_by),
                reason: None,
            },
            ApprovalDecision::Denied {
                resolved_by,
                reason,
            } => ApprovalOutcome {
                status: "denied".to_string(),
                request_id: request_id.to_string(),
                approved: false,
                resolved_by: Some(*resolved_by),
                reason: reason.clone(),
            },
            ApprovalDecision::TimedOut => ApprovalOutcome {
                status: "timed_out".to_string(),
                request_id: request_id.to_string(),
                approved: false,
                resolved_by: None,
                reason: Some("Approval request timed out".to_string()),
            },
        }
    }
}

#[tool_router]
impl DiscordControlServer {
    #[tool(description = "List all channels in a Discord guild.")]
    async fn discord_list_channels(
        &self,
        Parameters(params): Parameters<ListChannelsParams>,
    ) -> Result<CallToolResult, McpError> {
        let channels = self
            .http
            .get_channels(GuildId::new(params.guild_id))
            .await
            .map_err(|e| McpError::internal_error(format!("Discord API error: {e}"), None))?;

        let list: Vec<Value> = channels
            .into_iter()
            .map(|c| {
                json!({
                    "id": c.id.get(),
                    "name": c.name,
                    "kind": format!("{:?}", c.kind),
                    "parent_id": c.parent_id.map(|p| p.get()),
                    "topic": c.topic,
                    "position": c.position,
                })
            })
            .collect();

        Self::ok_json(json!({ "channels": list }))
    }

    #[tool(
        description = "Create a text, category, forum (with optional tags), voice, or announcement channel in a Discord guild."
    )]
    async fn discord_create_channel(
        &self,
        Parameters(params): Parameters<CreateChannelParams>,
    ) -> Result<CallToolResult, McpError> {
        let kind = match params
            .kind
            .as_deref()
            .unwrap_or("text")
            .to_lowercase()
            .as_str()
        {
            "text" => ChannelType::Text,
            "category" => ChannelType::Category,
            "forum" => ChannelType::Forum,
            "voice" => ChannelType::Voice,
            "announcement" | "news" => ChannelType::News,
            other => {
                return Self::err_text(format!(
                    "Unsupported channel kind '{other}'. Expected text, category, forum, voice, or announcement."
                ));
            }
        };

        let mut builder = CreateChannel::new(&params.name).kind(kind);
        if let Some(parent_id) = params.parent_id {
            builder = builder.category(ChannelId::new(parent_id));
        }
        if let Some(topic) = params.topic.as_deref() {
            builder = builder.topic(topic);
        }
        if let Some(tags) = params.forum_tags {
            let forum_tags: Vec<ForumTag> = tags
                .into_iter()
                .enumerate()
                .filter_map(|(idx, name)| {
                    serde_json::from_value(json!({
                        "id": (idx + 1).to_string(),
                        "name": name,
                        "moderated": false
                    }))
                    .ok()
                })
                .collect();
            builder = builder.available_tags(forum_tags);
        }

        let channel = GuildId::new(params.guild_id)
            .create_channel(&self.http, builder)
            .await
            .map_err(|e| McpError::internal_error(format!("Discord API error: {e}"), None))?;

        Self::ok_json(json!({
            "id": channel.id.get(),
            "name": channel.name,
            "kind": format!("{:?}", channel.kind),
            "parent_id": channel.parent_id.map(|p| p.get()),
        }))
    }

    #[tool(
        description = "Create a public or private thread in a Discord channel, optionally posting an initial message."
    )]
    async fn discord_create_thread(
        &self,
        Parameters(params): Parameters<CreateThreadParams>,
    ) -> Result<CallToolResult, McpError> {
        let kind = if params.private.unwrap_or(false) {
            ChannelType::PrivateThread
        } else {
            ChannelType::PublicThread
        };

        let mut builder = CreateThread::new(&params.name).kind(kind);
        if let Some(mins) = params.auto_archive_duration {
            let duration = match mins {
                60 => AutoArchiveDuration::OneHour,
                1440 => AutoArchiveDuration::OneDay,
                4320 => AutoArchiveDuration::ThreeDays,
                10080 => AutoArchiveDuration::OneWeek,
                _ => AutoArchiveDuration::OneDay,
            };
            builder = builder.auto_archive_duration(duration);
        }

        let thread = ChannelId::new(params.channel_id)
            .create_thread(&self.http, builder)
            .await
            .map_err(|e| McpError::internal_error(format!("Discord API error: {e}"), None))?;

        if let Some(initial) = params.initial_message.as_deref() {
            for chunk in MessageChunker::split_message(initial, 1950) {
                thread.id.say(&self.http, chunk).await.map_err(|e| {
                    McpError::internal_error(format!("Discord API error: {e}"), None)
                })?;
            }
        }

        Self::ok_json(json!({
            "id": thread.id.get(),
            "name": thread.name,
            "parent_id": thread.parent_id.map(|p| p.get()),
        }))
    }

    #[tool(
        description = "Send a plain text/markdown message to a Discord channel or thread (chunked safely under 2000 chars)."
    )]
    async fn discord_send_message(
        &self,
        Parameters(params): Parameters<SendMessageParams>,
    ) -> Result<CallToolResult, McpError> {
        let chunks = MessageChunker::split_message(&params.content, 1950);
        let channel_id = ChannelId::new(params.channel_id);
        let mut message_ids = Vec::with_capacity(chunks.len());

        for chunk in chunks {
            let msg = channel_id
                .say(&self.http, chunk)
                .await
                .map_err(|e| McpError::internal_error(format!("Discord API error: {e}"), None))?;
            message_ids.push(msg.id.get());
        }

        Self::ok_json(json!({
            "channel_id": params.channel_id,
            "message_ids": message_ids,
        }))
    }

    #[tool(
        description = "Post a rich Discord Components V2 card (Container + TextDisplay + optional ActionRow buttons)."
    )]
    async fn discord_post_card(
        &self,
        Parameters(params): Parameters<PostCardParams>,
    ) -> Result<CallToolResult, McpError> {
        let mut content = format!("### {}\n{}", params.title, params.body);
        if let Some(footer) = params.footer.as_deref().filter(|f| !f.trim().is_empty()) {
            content.push_str(&format!("\n-# {}", footer.trim()));
        }

        let mut inner: Vec<ComponentV2> = vec![TextDisplay::new(content).into()];

        if let Some(buttons) = params.buttons.filter(|b| !b.is_empty()) {
            inner.push(Separator::divider().into());
            let mut row_buttons = Vec::with_capacity(buttons.len().min(5));
            for btn in buttons.into_iter().take(5) {
                let comp = if let Some(url) = btn.url {
                    Button::link(url, btn.label)
                } else {
                    let style = match btn
                        .style
                        .as_deref()
                        .unwrap_or("primary")
                        .to_lowercase()
                        .as_str()
                    {
                        "secondary" => ButtonStyle::Secondary,
                        "success" => ButtonStyle::Success,
                        "danger" => ButtonStyle::Danger,
                        _ => ButtonStyle::Primary,
                    };
                    let cid = btn
                        .custom_id
                        .unwrap_or_else(|| format!("v2:btn:{}", uuid::Uuid::new_v4()));
                    Button::new(style, cid, btn.label)
                };
                row_buttons.push(comp.into());
            }
            inner.push(ActionRow::new(row_buttons).into());
        }

        let mut container = Container::new(inner);
        if let Some(color) = params.accent_color {
            container = container.accent_color(color);
        }

        let payload = ComponentsV2Payload::new(vec![container.into()]);
        let msg =
            components_v2::send_v2_message(&self.http, ChannelId::new(params.channel_id), &payload)
                .await
                .map_err(|e| McpError::internal_error(format!("Discord API error: {e}"), None))?;

        Self::ok_json(json!({
            "channel_id": params.channel_id,
            "message_id": msg.id.get(),
        }))
    }

    #[tool(description = "List all roles in a Discord guild.")]
    async fn discord_list_roles(
        &self,
        Parameters(params): Parameters<ListRolesParams>,
    ) -> Result<CallToolResult, McpError> {
        let roles = self
            .http
            .get_guild_roles(GuildId::new(params.guild_id))
            .await
            .map_err(|e| McpError::internal_error(format!("Discord API error: {e}"), None))?;

        let list: Vec<Value> = roles
            .into_iter()
            .map(|r| {
                json!({
                    "id": r.id.get(),
                    "name": r.name,
                    "color": r.colour.0,
                    "permissions": r.permissions.bits(),
                    "position": r.position,
                    "hoist": r.hoist,
                    "mentionable": r.mentionable,
                })
            })
            .collect();

        Self::ok_json(json!({ "roles": list }))
    }

    #[tool(description = "List scheduled events in a Discord guild.")]
    async fn discord_list_scheduled_events(
        &self,
        Parameters(params): Parameters<ListScheduledEventsParams>,
    ) -> Result<CallToolResult, McpError> {
        let events = self
            .http
            .get_scheduled_events(
                GuildId::new(params.guild_id),
                params.with_user_counts.unwrap_or(false),
            )
            .await
            .map_err(|e| McpError::internal_error(format!("Discord API error: {e}"), None))?;

        let list: Vec<Value> = events
            .into_iter()
            .map(|e| {
                json!({
                    "id": e.id.get(),
                    "name": e.name,
                    "description": e.description,
                    "start_time": e.start_time.to_string(),
                    "end_time": e.end_time.map(|t| t.to_string()),
                    "channel_id": e.channel_id.map(|c| c.get()),
                    "user_count": e.user_count,
                })
            })
            .collect();

        Self::ok_json(json!({ "events": list }))
    }

    #[tool(description = "Create a scheduled event in a Discord guild.")]
    async fn discord_create_scheduled_event(
        &self,
        Parameters(params): Parameters<CreateScheduledEventParams>,
    ) -> Result<CallToolResult, McpError> {
        let start_time = Timestamp::parse(&params.start_time).map_err(|e| {
            McpError::invalid_params(format!("Invalid start_time ISO-8601 timestamp: {e}"), None)
        })?;

        let entity_type = match params
            .entity_type
            .as_deref()
            .unwrap_or_else(|| {
                if params.location.is_some() {
                    "external"
                } else {
                    "voice"
                }
            })
            .to_lowercase()
            .as_str()
        {
            "external" => ScheduledEventType::External,
            "voice" => ScheduledEventType::Voice,
            "stage" | "stage_instance" => ScheduledEventType::StageInstance,
            other => {
                return Self::err_text(format!(
                    "Unsupported entity_type '{other}'. Expected external, voice, or stage."
                ));
            }
        };

        let mut builder = CreateScheduledEvent::new(entity_type, &params.name, start_time);
        if let Some(desc) = params.description.as_deref() {
            builder = builder.description(desc);
        }
        if let Some(end_str) = params.end_time.as_deref() {
            let end_time = Timestamp::parse(end_str).map_err(|e| {
                McpError::invalid_params(format!("Invalid end_time ISO-8601 timestamp: {e}"), None)
            })?;
            builder = builder.end_time(end_time);
        }
        if let Some(loc) = params.location.as_deref() {
            builder = builder.location(loc);
        }
        if let Some(cid) = params.channel_id {
            builder = builder.channel_id(ChannelId::new(cid));
        }

        let event = GuildId::new(params.guild_id)
            .create_scheduled_event(&self.http, builder)
            .await
            .map_err(|e| McpError::internal_error(format!("Discord API error: {e}"), None))?;

        Self::ok_json(json!({
            "id": event.id.get(),
            "name": event.name,
            "start_time": event.start_time.to_string(),
        }))
    }

    #[tool(description = "Search persistent FTS5 memories scoped by channel, project, or global.")]
    async fn memory_search(
        &self,
        Parameters(params): Parameters<MemorySearchParams>,
    ) -> Result<CallToolResult, McpError> {
        let entries = self
            .db
            .search_memories(
                &params.query,
                params.scope.as_deref(),
                params.limit.unwrap_or(10),
            )
            .await
            .map_err(|e| McpError::internal_error(format!("Database error: {e}"), None))?;

        Self::ok_json(json!({ "memories": entries }))
    }

    #[tool(
        description = "Insert a new memory entry or update an existing one by ID in SQLite FTS5."
    )]
    async fn memory_upsert(
        &self,
        Parameters(params): Parameters<MemoryUpsertParams>,
    ) -> Result<CallToolResult, McpError> {
        let tags = params.tags.as_deref().unwrap_or("");
        if let Some(id) = params.id {
            let updated = self
                .db
                .update_memory(id, &params.title, &params.content, tags)
                .await
                .map_err(|e| McpError::internal_error(format!("Database error: {e}"), None))?;
            Self::ok_json(json!({ "id": id, "updated": updated }))
        } else {
            let scope = params.scope.as_deref().unwrap_or("global");
            let source = params.source.as_deref().unwrap_or("mcp");
            let id = self
                .db
                .insert_memory(scope, &params.title, &params.content, tags, source)
                .await
                .map_err(|e| McpError::internal_error(format!("Database error: {e}"), None))?;
            Self::ok_json(json!({ "id": id, "created": true }))
        }
    }

    #[tool(description = "List or FTS5-search indexed SKILL.md skills.")]
    async fn skills_list(
        &self,
        Parameters(params): Parameters<SkillsListParams>,
    ) -> Result<CallToolResult, McpError> {
        let limit = params.limit.unwrap_or(50);
        let skills = match params.query.as_deref().filter(|q| !q.trim().is_empty()) {
            Some(q) => self.db.search_skills(q, limit).await,
            None => self.db.list_skills(limit).await,
        }
        .map_err(|e| McpError::internal_error(format!("Database error: {e}"), None))?;

        Self::ok_json(json!({ "skills": skills }))
    }

    #[tool(description = "Load the full SKILL.md instructions for an indexed skill by name.")]
    async fn skill_load(
        &self,
        Parameters(params): Parameters<SkillLoadParams>,
    ) -> Result<CallToolResult, McpError> {
        let Some(skill) = self
            .db
            .get_skill(&params.name)
            .await
            .map_err(|e| McpError::internal_error(format!("Database error: {e}"), None))?
        else {
            return Self::err_text(format!("Skill '{}' not found in index.", params.name));
        };

        let content = match tokio::fs::read_to_string(Path::new(&skill.path)).await {
            Ok(text) => text,
            Err(_) => skill.body_preview.clone(),
        };

        Self::ok_json(json!({
            "name": skill.name,
            "path": skill.path,
            "description": skill.description,
            "source": skill.source,
            "content": content,
        }))
    }

    #[tool(
        description = "Post an interactive 'Open Form' Components V2 card in Discord, wait for the user to submit the modal form, and return the structured field values."
    )]
    async fn discord_prompt_modal(
        &self,
        Parameters(params): Parameters<PromptModalParams>,
    ) -> Result<CallToolResult, McpError> {
        if params.fields.is_empty() || params.fields.len() > 5 {
            return Self::err_text("Discord modals support between 1 and 5 fields.");
        }

        let fields: Vec<ModalField> = params.fields.into_iter().map(Into::into).collect();
        let ttl = params.ttl_secs.map(Duration::from_secs);
        let title_with_desc = match params
            .description
            .as_deref()
            .filter(|d| !d.trim().is_empty())
        {
            Some(desc) => format!("{}\n{}", params.title, desc.trim()),
            None => params.title.clone(),
        };

        let (req, rx) = self
            .bridge
            .register_modal(
                params.channel_id,
                params.authorized_user_id,
                params.title,
                fields,
                ttl,
            )
            .await;

        let mut posted_msg_id: Option<u64> = None;
        if !self.skip_discord_post {
            let mut card_req = req.clone();
            card_req.title = title_with_desc;
            let payload = build_modal_trigger_card(&card_req, None, false);
            match components_v2::send_v2_message(
                &self.http,
                ChannelId::new(params.channel_id),
                &payload,
            )
            .await
            {
                Ok(msg) => {
                    let mid = msg.id.get();
                    posted_msg_id = Some(mid);
                    self.bridge.set_modal_message_id(&req.id, mid).await;
                }
                Err(e) => {
                    self.bridge.cancel_modal(&req.id).await;
                    return Err(McpError::internal_error(
                        format!(
                            "Failed to post modal trigger card to Discord channel {}: {e}",
                            params.channel_id
                        ),
                        None,
                    ));
                }
            }
        }

        let result = self.bridge.await_modal(&req.id, rx, ttl).await;

        match result {
            Ok(submission) => {
                if let Some(mid) = posted_msg_id {
                    let updated =
                        build_modal_trigger_card(&req, Some(submission.submitted_by), false);
                    let _ = components_v2::edit_v2_message(
                        &self.http,
                        ChannelId::new(params.channel_id),
                        MessageId::new(mid),
                        &updated,
                    )
                    .await;
                }
                Self::ok_json(json!({
                    "status": "submitted",
                    "request_id": submission.request_id,
                    "submitted_by": submission.submitted_by,
                    "values": submission.values,
                }))
            }
            Err(e) => {
                if let Some(mid) = posted_msg_id {
                    let updated = build_modal_trigger_card(&req, None, true);
                    let _ = components_v2::edit_v2_message(
                        &self.http,
                        ChannelId::new(params.channel_id),
                        MessageId::new(mid),
                        &updated,
                    )
                    .await;
                }
                Self::ok_json(json!({
                    "status": "timed_out",
                    "request_id": req.id,
                    "error": e.to_string(),
                }))
            }
        }
    }

    #[tool(
        description = "Post a Components V2 [Approve]/[Deny] card in Discord and block until a user approves, denies, or the request times out."
    )]
    async fn discord_request_approval(
        &self,
        Parameters(params): Parameters<RequestApprovalParams>,
    ) -> Result<CallToolResult, McpError> {
        let (request_id, decision) = self
            .acquire_approval(
                params.channel_id,
                params.authorized_user_id,
                &params.tool_name,
                &params.summary,
                params.details,
                params.ttl_secs,
            )
            .await?;

        let outcome = Self::format_denial(&request_id, &decision);
        Self::ok_json(serde_json::to_value(outcome).unwrap_or(Value::Null))
    }

    #[tool(
        description = "[GATED] Delete a Discord channel after acquiring explicit Approve/Deny confirmation via Discord Components V2."
    )]
    async fn discord_delete_channel(
        &self,
        Parameters(params): Parameters<DeleteChannelParams>,
    ) -> Result<CallToolResult, McpError> {
        let approval_channel = params.approval_channel_id.unwrap_or(params.channel_id);
        let summary = format!(
            "Delete Discord channel <#{}> ({})",
            params.channel_id, params.channel_id
        );
        let (request_id, decision) = self
            .acquire_approval(
                approval_channel,
                params.authorized_user_id,
                "discord_delete_channel",
                &summary,
                params.reason.clone(),
                params.ttl_secs,
            )
            .await?;

        if !decision.is_approved() {
            let outcome = Self::format_denial(&request_id, &decision);
            return Self::ok_json(serde_json::to_value(outcome).unwrap_or(Value::Null));
        }

        ChannelId::new(params.channel_id)
            .delete(&self.http)
            .await
            .map_err(|e| McpError::internal_error(format!("Discord API error: {e}"), None))?;

        Self::ok_json(json!({
            "status": "executed",
            "request_id": request_id,
            "deleted_channel_id": params.channel_id,
        }))
    }

    #[tool(
        description = "[GATED] Modify a Discord role's name, permissions, color, hoist, or mentionable settings after acquiring explicit Approve/Deny confirmation."
    )]
    async fn discord_modify_role_or_permissions(
        &self,
        Parameters(params): Parameters<ModifyRoleParams>,
    ) -> Result<CallToolResult, McpError> {
        let summary = format!(
            "Modify role <@&{}> in guild {}",
            params.role_id, params.guild_id
        );
        let details = serde_json::to_string_pretty(&params).ok();
        let (request_id, decision) = self
            .acquire_approval(
                params.approval_channel_id,
                params.authorized_user_id,
                "discord_modify_role_or_permissions",
                &summary,
                details,
                params.ttl_secs,
            )
            .await?;

        if !decision.is_approved() {
            let outcome = Self::format_denial(&request_id, &decision);
            return Self::ok_json(serde_json::to_value(outcome).unwrap_or(Value::Null));
        }

        let mut builder = EditRole::new();
        if let Some(name) = params.name.as_deref() {
            builder = builder.name(name);
        }
        if let Some(perms) = params.permissions {
            builder = builder.permissions(Permissions::from_bits_truncate(perms));
        }
        if let Some(color) = params.color {
            builder = builder.colour(color);
        }
        if let Some(hoist) = params.hoist {
            builder = builder.hoist(hoist);
        }
        if let Some(mentionable) = params.mentionable {
            builder = builder.mentionable(mentionable);
        }

        let role = GuildId::new(params.guild_id)
            .edit_role(&self.http, RoleId::new(params.role_id), builder)
            .await
            .map_err(|e| McpError::internal_error(format!("Discord API error: {e}"), None))?;

        Self::ok_json(json!({
            "status": "executed",
            "request_id": request_id,
            "role_id": role.id.get(),
            "name": role.name,
            "permissions": role.permissions.bits(),
        }))
    }

    #[tool(
        description = "[GATED] Kick or ban a guild member after acquiring explicit Approve/Deny confirmation."
    )]
    async fn discord_kick_or_ban_member(
        &self,
        Parameters(params): Parameters<KickOrBanMemberParams>,
    ) -> Result<CallToolResult, McpError> {
        let action = params.action.to_lowercase();
        if action != "kick" && action != "ban" {
            return Self::err_text(format!(
                "Unsupported action '{}'. Expected 'kick' or 'ban'.",
                params.action
            ));
        }

        let summary = format!(
            "{} user <@{}> ({}) from guild {}",
            if action == "ban" { "Ban" } else { "Kick" },
            params.user_id,
            params.user_id,
            params.guild_id
        );
        let (request_id, decision) = self
            .acquire_approval(
                params.approval_channel_id,
                params.authorized_user_id,
                "discord_kick_or_ban_member",
                &summary,
                params.reason.clone(),
                params.ttl_secs,
            )
            .await?;

        if !decision.is_approved() {
            let outcome = Self::format_denial(&request_id, &decision);
            return Self::ok_json(serde_json::to_value(outcome).unwrap_or(Value::Null));
        }

        let guild = GuildId::new(params.guild_id);
        let user = UserId::new(params.user_id);
        let reason = params
            .reason
            .as_deref()
            .unwrap_or("Action approved via MCP");

        if action == "ban" {
            let dmd = params.delete_message_days.unwrap_or(0).min(7);
            guild
                .ban_with_reason(&self.http, user, dmd, reason)
                .await
                .map_err(|e| McpError::internal_error(format!("Discord API error: {e}"), None))?;
        } else {
            guild
                .kick_with_reason(&self.http, user, reason)
                .await
                .map_err(|e| McpError::internal_error(format!("Discord API error: {e}"), None))?;
        }

        Self::ok_json(json!({
            "status": "executed",
            "request_id": request_id,
            "action": action,
            "guild_id": params.guild_id,
            "user_id": params.user_id,
        }))
    }

    #[tool(
        description = "[GATED] Bulk delete 1-100 messages in a Discord channel after acquiring explicit Approve/Deny confirmation."
    )]
    async fn discord_bulk_delete_messages(
        &self,
        Parameters(params): Parameters<BulkDeleteMessagesParams>,
    ) -> Result<CallToolResult, McpError> {
        if params.message_ids.is_empty() || params.message_ids.len() > 100 {
            return Self::err_text("message_ids must contain between 1 and 100 IDs.");
        }

        let approval_channel = params.approval_channel_id.unwrap_or(params.channel_id);
        let summary = format!(
            "Bulk delete {} message(s) in <#{}>",
            params.message_ids.len(),
            params.channel_id
        );
        let (request_id, decision) = self
            .acquire_approval(
                approval_channel,
                params.authorized_user_id,
                "discord_bulk_delete_messages",
                &summary,
                params.reason.clone(),
                params.ttl_secs,
            )
            .await?;

        if !decision.is_approved() {
            let outcome = Self::format_denial(&request_id, &decision);
            return Self::ok_json(serde_json::to_value(outcome).unwrap_or(Value::Null));
        }

        let ch = ChannelId::new(params.channel_id);
        let count = params.message_ids.len();
        if count == 1 {
            ch.delete_message(&self.http, MessageId::new(params.message_ids[0]))
                .await
                .map_err(|e| McpError::internal_error(format!("Discord API error: {e}"), None))?;
        } else {
            let ids: Vec<MessageId> = params.message_ids.into_iter().map(MessageId::new).collect();
            ch.delete_messages(&self.http, ids)
                .await
                .map_err(|e| McpError::internal_error(format!("Discord API error: {e}"), None))?;
        }

        Self::ok_json(json!({
            "status": "executed",
            "request_id": request_id,
            "channel_id": params.channel_id,
            "deleted_count": count,
        }))
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for DiscordControlServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new(
                "zeron-discord-control",
                env!("CARGO_PKG_VERSION"),
            ))
            .with_instructions(
                "Discord Server Control, FTS5 Memory/Skills, Modal Input, and Two-Tier Approval Gate MCP Server.",
            )
    }
}
