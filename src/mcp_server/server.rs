use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, ContentBlock, Implementation, ServerCapabilities, ServerConfig};
use rmcp::{tool, tool_handler, tool_router, ErrorData as McpError, ServerHandler};
use serde_json::{json, Value};
use serenity::all::{
    AutoArchiveDuration, ChannelId, ChannelType, CreateAttachment, CreateChannel, CreateMessage,
    CreateScheduledEvent, CreateThread, EditChannel, EditMember, EditMessage, EditProfile,
    EditRole, ForumTag, GetMessages, GuildId, Http, MessageId, MessageReference, Permissions,
    ReactionType, RoleId, ScheduledEventType, Timestamp, UserId,
};
use tracing::warn;

const MAX_DISCORD_ATTACHMENT_BYTES: u64 = 20 * 1024 * 1024; // 20 MB

use crate::bridge::{ApprovalDecision, InteractionBridge, ModalField};
use crate::db::DbStore;
use crate::discord::components_v2::{
    self, build_approval_card, build_modal_trigger_card, ActionRow, Button, ButtonStyle,
    ComponentV2, ComponentsV2Payload, Container, Separator, TextDisplay,
};
use crate::discord::formatter::MessageChunker;

use super::types::*;

/// Embedded `rmcp 3.12.0` MCP server exposing Discord Server Control, Skills,
/// Mid-Turn Modal Bridge, Localhost Preview, DMs, Identity, and Two-Tier Safety Rail approval tools.
#[derive(Clone)]
pub struct DiscordControlServer {
    http: Arc<Http>,
    bridge: InteractionBridge,
    db: DbStore,
    tool_router: ToolRouter<Self>,
    skip_discord_post: bool,
    magpie_url: Option<String>,
    update_secret: Option<String>,
}

impl DiscordControlServer {
    pub fn new(http: Arc<Http>, bridge: InteractionBridge, db: DbStore) -> Self {
        Self {
            http,
            bridge,
            db,
            tool_router: Self::tool_router(),
            skip_discord_post: false,
            magpie_url: None,
            update_secret: None,
        }
    }

    pub fn with_worker_config(
        mut self,
        magpie_url: Option<String>,
        update_secret: Option<String>,
    ) -> Self {
        self.magpie_url = magpie_url;
        self.update_secret = update_secret;
        self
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
        description = "Send a text/markdown message to a Discord channel or thread (chunked under 2000 chars), with optional <20MB file attachments and optional reply target."
    )]
    async fn discord_send_message(
        &self,
        Parameters(params): Parameters<SendMessageParams>,
    ) -> Result<CallToolResult, McpError> {
        let attachment_paths = params.attachment_paths.unwrap_or_default();
        let attachments = load_attachments_under_20mb(&attachment_paths).await?;

        let chunks = if params.content.trim().is_empty() {
            vec![String::new()]
        } else {
            MessageChunker::split_message(&params.content, 1950)
        };
        let channel_id = ChannelId::new(params.channel_id);
        let mut message_ids = Vec::with_capacity(chunks.len());
        let mut attachments_opt = Some(attachments);

        for (i, chunk) in chunks.into_iter().enumerate() {
            let mut msg_builder = CreateMessage::new();
            if !chunk.trim().is_empty() {
                msg_builder = msg_builder.content(chunk);
            }
            if i == 0 {
                if let Some(reply_id) = params.reply_to_message_id {
                    msg_builder = msg_builder.reference_message(MessageReference::from((
                        channel_id,
                        MessageId::new(reply_id),
                    )));
                }
                if let Some(atts) = attachments_opt.take() {
                    if !atts.is_empty() {
                        msg_builder = msg_builder.add_files(atts);
                    }
                }
            }
            let msg = channel_id
                .send_message(&self.http, msg_builder)
                .await
                .map_err(|e| McpError::internal_error(format!("Discord API error: {e}"), None))?;
            message_ids.push(msg.id.get());
        }

        Self::ok_json(json!({
            "channel_id": params.channel_id,
            "message_ids": message_ids,
            "attachments_sent": attachment_paths.len(),
        }))
    }

    #[tool(
        description = "Send a local file (< 20MB, such as a generated image, chart, or markdown report) to a Discord channel or thread with an optional caption."
    )]
    async fn discord_send_file(
        &self,
        Parameters(params): Parameters<SendFileParams>,
    ) -> Result<CallToolResult, McpError> {
        let atts = load_attachments_under_20mb(std::slice::from_ref(&params.file_path)).await?;
        let mut msg_builder = CreateMessage::new().add_files(atts);
        if let Some(cap) = params.caption.as_deref().filter(|s| !s.trim().is_empty()) {
            let trimmed = truncate_utf8_prefix(cap, 1950);
            msg_builder = msg_builder.content(trimmed);
        }
        let msg = ChannelId::new(params.channel_id)
            .send_message(&self.http, msg_builder)
            .await
            .map_err(|e| McpError::internal_error(format!("Discord API error: {e}"), None))?;

        Self::ok_json(json!({
            "channel_id": params.channel_id,
            "message_id": msg.id.get(),
            "file_path": params.file_path,
        }))
    }

    #[tool(
        description = "Send a private Direct Message (DM) to any Discord user by user_id, with optional <20MB file attachments."
    )]
    async fn discord_send_dm(
        &self,
        Parameters(params): Parameters<SendDmParams>,
    ) -> Result<CallToolResult, McpError> {
        let attachment_paths = params.attachment_paths.unwrap_or_default();
        let attachments = load_attachments_under_20mb(&attachment_paths).await?;

        let dm_channel = UserId::new(params.user_id)
            .create_dm_channel(&self.http)
            .await
            .map_err(|e| {
                McpError::internal_error(format!("Failed to open DM channel: {e}"), None)
            })?;

        let chunks = if params.content.trim().is_empty() {
            vec![String::new()]
        } else {
            MessageChunker::split_message(&params.content, 1950)
        };
        let mut message_ids = Vec::with_capacity(chunks.len());
        let mut attachments_opt = Some(attachments);

        for (i, chunk) in chunks.into_iter().enumerate() {
            let mut msg_builder = CreateMessage::new();
            if !chunk.trim().is_empty() {
                msg_builder = msg_builder.content(chunk);
            }
            if i == 0 {
                if let Some(atts) = attachments_opt.take() {
                    if !atts.is_empty() {
                        msg_builder = msg_builder.add_files(atts);
                    }
                }
            }
            let sent = dm_channel
                .id
                .send_message(&self.http, msg_builder)
                .await
                .map_err(|e| McpError::internal_error(format!("Failed to send DM: {e}"), None))?;
            message_ids.push(sent.id.get());
        }

        Self::ok_json(json!({
            "user_id": params.user_id,
            "dm_channel_id": dm_channel.id.get(),
            "message_ids": message_ids,
            "attachments_sent": attachment_paths.len(),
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

    #[tool(
        description = "Read recent chat messages from any accessible Discord channel or thread (includes author name, username, user_id, timestamp, content, attachments, and reactions)."
    )]
    async fn discord_read_channel_messages(
        &self,
        Parameters(params): Parameters<ReadChannelMessagesParams>,
    ) -> Result<CallToolResult, McpError> {
        let limit = params.limit.unwrap_or(25).clamp(1, 100);
        let mut query = GetMessages::new().limit(limit);
        if let Some(before) = params.before_message_id {
            query = query.before(MessageId::new(before));
        }

        let messages = ChannelId::new(params.channel_id)
            .messages(&self.http, query)
            .await
            .map_err(|e| McpError::internal_error(format!("Discord API error: {e}"), None))?;

        let items: Vec<Value> = messages
            .into_iter()
            .rev()
            .map(|m| {
                let atts: Vec<Value> = m
                    .attachments
                    .iter()
                    .map(|a| {
                        json!({
                            "filename": a.filename,
                            "url": a.url,
                            "size": a.size,
                            "content_type": a.content_type,
                        })
                    })
                    .collect();
                let reactions: Vec<Value> = m
                    .reactions
                    .iter()
                    .map(|r| {
                        json!({
                            "emoji": r.reaction_type.to_string(),
                            "count": r.count,
                        })
                    })
                    .collect();
                json!({
                    "id": m.id.get(),
                    "author_name": m.author.global_name.as_deref().unwrap_or(&m.author.name),
                    "username": m.author.name,
                    "user_id": m.author.id.get(),
                    "is_bot": m.author.bot,
                    "timestamp": m.timestamp.to_string(),
                    "content": m.content,
                    "attachments": atts,
                    "reactions": reactions,
                    "reply_to_message_id": m.referenced_message.as_ref().map(|r| r.id.get()),
                })
            })
            .collect();

        Self::ok_json(json!({
            "channel_id": params.channel_id,
            "count": items.len(),
            "messages": items,
        }))
    }

    #[tool(
        description = "Read private Direct Message (DM) conversation history between the bot and a specific Discord user by user_id."
    )]
    async fn discord_read_dm_messages(
        &self,
        Parameters(params): Parameters<ReadDmMessagesParams>,
    ) -> Result<CallToolResult, McpError> {
        let limit = params.limit.unwrap_or(25).clamp(1, 100);
        let dm_channel = UserId::new(params.user_id)
            .create_dm_channel(&self.http)
            .await
            .map_err(|e| {
                McpError::internal_error(format!("Failed to open DM channel: {e}"), None)
            })?;

        let messages = dm_channel
            .id
            .messages(&self.http, GetMessages::new().limit(limit))
            .await
            .map_err(|e| McpError::internal_error(format!("Discord API error: {e}"), None))?;

        let items: Vec<Value> = messages
            .into_iter()
            .rev()
            .map(|m| {
                json!({
                    "id": m.id.get(),
                    "author_name": m.author.global_name.as_deref().unwrap_or(&m.author.name),
                    "username": m.author.name,
                    "user_id": m.author.id.get(),
                    "is_bot": m.author.bot,
                    "timestamp": m.timestamp.to_string(),
                    "content": m.content,
                })
            })
            .collect();

        Self::ok_json(json!({
            "user_id": params.user_id,
            "dm_channel_id": dm_channel.id.get(),
            "count": items.len(),
            "messages": items,
        }))
    }

    #[tool(
        description = "List active DM sessions stored in SQLite (people the bot has recently talked to in private DMs)."
    )]
    async fn discord_list_dm_contacts(&self) -> Result<CallToolResult, McpError> {
        let sessions = self
            .db
            .list_sessions()
            .await
            .map_err(|e| McpError::internal_error(format!("Database error: {e}"), None))?;

        let dm_sessions: Vec<Value> = sessions
            .into_values()
            .filter(|s| s.guild_id.is_none() && !s.is_closed)
            .map(|s| {
                json!({
                    "dm_channel_id": s.channel_id,
                    "chat_id": s.chat_id,
                    "title": s.title,
                    "last_active_at": s.last_active_at,
                })
            })
            .collect();

        Self::ok_json(json!({
            "count": dm_sessions.len(),
            "dm_sessions": dm_sessions,
        }))
    }

    #[tool(
        description = "Get a comprehensive overview of a Discord server: name, owner, description, member counts, channels, roles, custom emojis, and active threads."
    )]
    async fn discord_get_server_overview(
        &self,
        Parameters(params): Parameters<GetServerOverviewParams>,
    ) -> Result<CallToolResult, McpError> {
        let gid = GuildId::new(params.guild_id);
        let guild = gid
            .to_partial_guild_with_counts(&self.http)
            .await
            .map_err(|e| McpError::internal_error(format!("Discord API error: {e}"), None))?;

        let owner_user = guild.owner_id.to_user(&self.http).await.ok();
        let channels = gid.channels(&self.http).await.unwrap_or_default();
        let active_threads = gid
            .get_active_threads(&self.http)
            .await
            .map(|t| t.threads)
            .unwrap_or_default();

        let roles: Vec<Value> = guild
            .roles
            .values()
            .map(|r| json!({ "id": r.id.get(), "name": r.name, "position": r.position }))
            .collect();
        let emojis: Vec<Value> = guild
            .emojis
            .values()
            .take(50)
            .map(|e| json!({ "id": e.id.get(), "name": e.name, "animated": e.animated }))
            .collect();
        let channel_summaries: Vec<Value> = channels
            .values()
            .map(|c| {
                json!({
                    "id": c.id.get(),
                    "name": c.name,
                    "kind": format!("{:?}", c.kind),
                    "topic": c.topic,
                    "parent_id": c.parent_id.map(|p| p.get()),
                })
            })
            .collect();
        let thread_summaries: Vec<Value> = active_threads
            .iter()
            .map(|t| {
                json!({
                    "id": t.id.get(),
                    "name": t.name,
                    "parent_id": t.parent_id.map(|p| p.get()),
                })
            })
            .collect();

        Self::ok_json(json!({
            "guild_id": guild.id.get(),
            "name": guild.name,
            "description": guild.description,
            "owner": {
                "id": guild.owner_id.get(),
                "username": owner_user.as_ref().map(|u| u.name.clone()),
                "display_name": owner_user.as_ref().and_then(|u| u.global_name.clone()),
            },
            "approximate_member_count": guild.approximate_member_count,
            "approximate_presence_count": guild.approximate_presence_count,
            "premium_tier": format!("{:?}", guild.premium_tier),
            "roles_count": roles.len(),
            "roles": roles,
            "emojis_count": emojis.len(),
            "emojis": emojis,
            "channels_count": channel_summaries.len(),
            "channels": channel_summaries,
            "active_threads_count": thread_summaries.len(),
            "active_threads": thread_summaries,
        }))
    }

    #[tool(
        description = "Get detailed information about a Discord channel or thread (name, topic, slowmode, NSFW, parent category, pinned message count)."
    )]
    async fn discord_get_channel_info(
        &self,
        Parameters(params): Parameters<GetChannelInfoParams>,
    ) -> Result<CallToolResult, McpError> {
        let ch_id = ChannelId::new(params.channel_id);
        let ch = ch_id
            .to_channel(&self.http)
            .await
            .map_err(|e| McpError::internal_error(format!("Discord API error: {e}"), None))?;

        let pins_count = ch_id.pins(&self.http).await.map(|p| p.len()).unwrap_or(0);

        match ch {
            serenity::all::Channel::Guild(gc) => Self::ok_json(json!({
                "id": gc.id.get(),
                "guild_id": gc.guild_id.get(),
                "name": gc.name,
                "kind": format!("{:?}", gc.kind),
                "topic": gc.topic,
                "nsfw": gc.nsfw,
                "rate_limit_per_user": gc.rate_limit_per_user,
                "position": gc.position,
                "parent_id": gc.parent_id.map(|p| p.get()),
                "pins_count": pins_count,
            })),
            serenity::all::Channel::Private(pc) => Self::ok_json(json!({
                "id": pc.id.get(),
                "kind": "DM",
                "recipient": {
                    "id": pc.recipient.id.get(),
                    "username": pc.recipient.name,
                    "display_name": pc.recipient.global_name,
                },
                "pins_count": pins_count,
            })),
            other => Self::ok_json(json!({
                "id": params.channel_id,
                "raw": format!("{:?}", other),
            })),
        }
    }

    #[tool(
        description = "List members of a Discord server (from Discord REST API when available, combined with SQLite tracked member identities)."
    )]
    async fn discord_list_members(
        &self,
        Parameters(params): Parameters<ListMembersParams>,
    ) -> Result<CallToolResult, McpError> {
        let limit = params.limit.unwrap_or(100).clamp(1, 200) as u64;
        let gid = GuildId::new(params.guild_id);

        if let Ok(rest_members) = gid.members(&self.http, Some(limit), None).await {
            let list: Vec<Value> = rest_members
                .into_iter()
                .map(|m| {
                    json!({
                        "user_id": m.user.id.get(),
                        "username": m.user.name,
                        "display_name": m.user.global_name,
                        "nickname": m.nick,
                        "is_bot": m.user.bot,
                        "roles": m.roles.iter().map(|r| r.get()).collect::<Vec<_>>(),
                    })
                })
                .collect();
            return Self::ok_json(json!({
                "guild_id": params.guild_id,
                "source": "discord_rest",
                "count": list.len(),
                "members": list,
            }));
        }

        // Fallback cleanly to SQLite tracked identities if GUILD_MEMBERS intent is restricted
        let db_members = self
            .db
            .list_guild_members(params.guild_id)
            .await
            .map_err(|e| McpError::internal_error(format!("Database error: {e}"), None))?;

        let list: Vec<Value> = db_members
            .into_iter()
            .take(limit as usize)
            .map(|m| {
                json!({
                    "user_id": m.user_id,
                    "username": m.username,
                    "display_name": m.global_name,
                    "nickname": m.nickname,
                    "roles": m.roles,
                    "is_owner": m.is_owner,
                    "is_bot": m.is_bot,
                })
            })
            .collect();

        Self::ok_json(json!({
            "guild_id": params.guild_id,
            "source": "sqlite_tracked_members",
            "count": list.len(),
            "members": list,
        }))
    }

    #[tool(description = "List all active threads in a Discord server.")]
    async fn discord_list_threads(
        &self,
        Parameters(params): Parameters<ListThreadsParams>,
    ) -> Result<CallToolResult, McpError> {
        let threads = GuildId::new(params.guild_id)
            .get_active_threads(&self.http)
            .await
            .map_err(|e| McpError::internal_error(format!("Discord API error: {e}"), None))?;

        let items: Vec<Value> = threads
            .threads
            .into_iter()
            .map(|t| {
                json!({
                    "id": t.id.get(),
                    "name": t.name,
                    "parent_id": t.parent_id.map(|p| p.get()),
                    "kind": format!("{:?}", t.kind),
                    "message_count": t.message_count,
                })
            })
            .collect();

        Self::ok_json(json!({
            "guild_id": params.guild_id,
            "count": items.len(),
            "threads": items,
        }))
    }

    #[tool(description = "React to a Discord message with a Unicode or custom emoji.")]
    async fn discord_add_reaction(
        &self,
        Parameters(params): Parameters<MessageReactionParams>,
    ) -> Result<CallToolResult, McpError> {
        let reaction = parse_reaction_type(&params.emoji)?;
        ChannelId::new(params.channel_id)
            .create_reaction(&self.http, MessageId::new(params.message_id), reaction)
            .await
            .map_err(|e| McpError::internal_error(format!("Discord API error: {e}"), None))?;

        Self::ok_json(json!({
            "status": "added",
            "channel_id": params.channel_id,
            "message_id": params.message_id,
            "emoji": params.emoji,
        }))
    }

    #[tool(description = "Remove the bot's reaction emoji from a Discord message.")]
    async fn discord_remove_reaction(
        &self,
        Parameters(params): Parameters<MessageReactionParams>,
    ) -> Result<CallToolResult, McpError> {
        let reaction = parse_reaction_type(&params.emoji)?;
        ChannelId::new(params.channel_id)
            .delete_reaction(
                &self.http,
                MessageId::new(params.message_id),
                None,
                reaction,
            )
            .await
            .map_err(|e| McpError::internal_error(format!("Discord API error: {e}"), None))?;

        Self::ok_json(json!({
            "status": "removed",
            "channel_id": params.channel_id,
            "message_id": params.message_id,
            "emoji": params.emoji,
        }))
    }

    #[tool(description = "Edit one of the bot's own messages in a Discord channel.")]
    async fn discord_edit_message(
        &self,
        Parameters(params): Parameters<EditMessageParams>,
    ) -> Result<CallToolResult, McpError> {
        let mut content = params.content.clone();
        if content.len() > 2000 {
            content.truncate(1997);
            content.push_str("...");
        }
        let msg = ChannelId::new(params.channel_id)
            .edit_message(
                &self.http,
                MessageId::new(params.message_id),
                EditMessage::new().content(content),
            )
            .await
            .map_err(|e| McpError::internal_error(format!("Discord API error: {e}"), None))?;

        Self::ok_json(json!({
            "channel_id": params.channel_id,
            "message_id": msg.id.get(),
            "edited": true,
        }))
    }

    #[tool(
        description = "Delete a message in Discord (requires Approve/Deny confirmation if deleting another user's message)."
    )]
    async fn discord_delete_message(
        &self,
        Parameters(params): Parameters<DeleteSingleMessageParams>,
    ) -> Result<CallToolResult, McpError> {
        let ch = ChannelId::new(params.channel_id);
        let mid = MessageId::new(params.message_id);

        let is_own = match (
            ch.message(&self.http, mid).await,
            self.http.get_current_user().await,
        ) {
            (Ok(m), Ok(me)) => m.author.id == me.id,
            _ => false,
        };

        if !is_own {
            let approval_channel = params.approval_channel_id.unwrap_or(params.channel_id);
            let (request_id, decision) = self
                .acquire_approval(
                    approval_channel,
                    params.authorized_user_id,
                    "discord_delete_message",
                    &format!(
                        "Delete message `{}` in <#{}>",
                        params.message_id, params.channel_id
                    ),
                    None,
                    None,
                )
                .await?;
            if !decision.is_approved() {
                let outcome = Self::format_denial(&request_id, &decision);
                return Self::ok_json(serde_json::to_value(outcome).unwrap_or(Value::Null));
            }
        }

        ch.delete_message(&self.http, mid)
            .await
            .map_err(|e| McpError::internal_error(format!("Discord API error: {e}"), None))?;

        Self::ok_json(json!({
            "channel_id": params.channel_id,
            "message_id": params.message_id,
            "deleted": true,
        }))
    }

    #[tool(description = "Pin a message in a Discord channel.")]
    async fn discord_pin_message(
        &self,
        Parameters(params): Parameters<PinMessageParams>,
    ) -> Result<CallToolResult, McpError> {
        ChannelId::new(params.channel_id)
            .pin(&self.http, MessageId::new(params.message_id))
            .await
            .map_err(|e| McpError::internal_error(format!("Discord API error: {e}"), None))?;

        Self::ok_json(json!({
            "channel_id": params.channel_id,
            "message_id": params.message_id,
            "pinned": true,
        }))
    }

    #[tool(description = "Unpin a message in a Discord channel.")]
    async fn discord_unpin_message(
        &self,
        Parameters(params): Parameters<PinMessageParams>,
    ) -> Result<CallToolResult, McpError> {
        ChannelId::new(params.channel_id)
            .unpin(&self.http, MessageId::new(params.message_id))
            .await
            .map_err(|e| McpError::internal_error(format!("Discord API error: {e}"), None))?;

        Self::ok_json(json!({
            "channel_id": params.channel_id,
            "message_id": params.message_id,
            "pinned": false,
        }))
    }

    #[tool(description = "List all pinned messages in a Discord channel.")]
    async fn discord_get_pinned_messages(
        &self,
        Parameters(params): Parameters<GetChannelInfoParams>,
    ) -> Result<CallToolResult, McpError> {
        let pins = ChannelId::new(params.channel_id)
            .pins(&self.http)
            .await
            .map_err(|e| McpError::internal_error(format!("Discord API error: {e}"), None))?;

        let items: Vec<Value> = pins
            .into_iter()
            .map(|m| {
                json!({
                    "id": m.id.get(),
                    "author": m.author.name,
                    "content": m.content,
                    "timestamp": m.timestamp.to_string(),
                })
            })
            .collect();

        Self::ok_json(json!({
            "channel_id": params.channel_id,
            "count": items.len(),
            "pins": items,
        }))
    }

    #[tool(
        description = "[GATED] Assign a role to a guild member after explicit Approve/Deny confirmation."
    )]
    async fn discord_assign_role(
        &self,
        Parameters(params): Parameters<MemberRoleParams>,
    ) -> Result<CallToolResult, McpError> {
        let summary = format!(
            "Assign role `<@&{}>` to `<@{}>` in guild `{}`",
            params.role_id, params.user_id, params.guild_id
        );
        let (request_id, decision) = self
            .acquire_approval(
                params.approval_channel_id,
                params.authorized_user_id,
                "discord_assign_role",
                &summary,
                params.reason.clone(),
                params.ttl_secs,
            )
            .await?;

        if !decision.is_approved() {
            let outcome = Self::format_denial(&request_id, &decision);
            return Self::ok_json(serde_json::to_value(outcome).unwrap_or(Value::Null));
        }

        self.http
            .add_member_role(
                GuildId::new(params.guild_id),
                UserId::new(params.user_id),
                RoleId::new(params.role_id),
                params.reason.as_deref(),
            )
            .await
            .map_err(|e| McpError::internal_error(format!("Discord API error: {e}"), None))?;

        Self::ok_json(json!({
            "status": "executed",
            "request_id": request_id,
            "user_id": params.user_id,
            "role_id": params.role_id,
        }))
    }

    #[tool(
        description = "[GATED] Remove a role from a guild member after explicit Approve/Deny confirmation."
    )]
    async fn discord_remove_role(
        &self,
        Parameters(params): Parameters<MemberRoleParams>,
    ) -> Result<CallToolResult, McpError> {
        let summary = format!(
            "Remove role `<@&{}>` from `<@{}>` in guild `{}`",
            params.role_id, params.user_id, params.guild_id
        );
        let (request_id, decision) = self
            .acquire_approval(
                params.approval_channel_id,
                params.authorized_user_id,
                "discord_remove_role",
                &summary,
                params.reason.clone(),
                params.ttl_secs,
            )
            .await?;

        if !decision.is_approved() {
            let outcome = Self::format_denial(&request_id, &decision);
            return Self::ok_json(serde_json::to_value(outcome).unwrap_or(Value::Null));
        }

        self.http
            .remove_member_role(
                GuildId::new(params.guild_id),
                UserId::new(params.user_id),
                RoleId::new(params.role_id),
                params.reason.as_deref(),
            )
            .await
            .map_err(|e| McpError::internal_error(format!("Discord API error: {e}"), None))?;

        Self::ok_json(json!({
            "status": "executed",
            "request_id": request_id,
            "user_id": params.user_id,
            "role_id": params.role_id,
        }))
    }

    #[tool(
        description = "[GATED] Edit a Discord channel's name, topic, or slowmode delay after Approve/Deny confirmation."
    )]
    async fn discord_edit_channel(
        &self,
        Parameters(params): Parameters<EditChannelParams>,
    ) -> Result<CallToolResult, McpError> {
        let approval_channel = params.approval_channel_id.unwrap_or(params.channel_id);
        let summary = format!("Edit channel <#{}> settings", params.channel_id);
        let (request_id, decision) = self
            .acquire_approval(
                approval_channel,
                params.authorized_user_id,
                "discord_edit_channel",
                &summary,
                params.reason.clone(),
                params.ttl_secs,
            )
            .await?;

        if !decision.is_approved() {
            let outcome = Self::format_denial(&request_id, &decision);
            return Self::ok_json(serde_json::to_value(outcome).unwrap_or(Value::Null));
        }

        let mut builder = EditChannel::new();
        if let Some(ref name) = params.name {
            builder = builder.name(name);
        }
        if let Some(ref topic) = params.topic {
            builder = builder.topic(topic);
        }
        if let Some(slowmode) = params.rate_limit_per_user {
            builder = builder.rate_limit_per_user(slowmode);
        }
        if let Some(ref reason) = params.reason {
            builder = builder.audit_log_reason(reason);
        }

        let ch = ChannelId::new(params.channel_id)
            .edit(&self.http, builder)
            .await
            .map_err(|e| McpError::internal_error(format!("Discord API error: {e}"), None))?;

        Self::ok_json(json!({
            "status": "executed",
            "request_id": request_id,
            "channel_id": ch.id.get(),
            "name": ch.name,
            "topic": ch.topic,
        }))
    }

    #[tool(description = "Change the bot's nickname in a specific Discord server (guild).")]
    async fn discord_update_bot_nickname(
        &self,
        Parameters(params): Parameters<UpdateBotNicknameParams>,
    ) -> Result<CallToolResult, McpError> {
        let nick = params
            .nickname
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        GuildId::new(params.guild_id)
            .edit_nickname(&self.http, nick)
            .await
            .map_err(|e| McpError::internal_error(format!("Discord API error: {e}"), None))?;

        Self::ok_json(json!({
            "guild_id": params.guild_id,
            "nickname": nick,
            "updated": true,
        }))
    }

    #[tool(
        description = "Change another server member's guild nickname (requires Manage Nicknames permission; cannot rename the server owner due to Discord hierarchy)."
    )]
    async fn discord_update_member_nickname(
        &self,
        Parameters(params): Parameters<UpdateMemberNicknameParams>,
    ) -> Result<CallToolResult, McpError> {
        let nick = params
            .nickname
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if let Some(n) = nick {
            if n.chars().count() > 32 {
                return Self::err_text("Discord nicknames must be 32 characters or fewer.");
            }
        }

        let builder = EditMember::new().nickname(nick.unwrap_or(""));
        if let Err(e) = GuildId::new(params.guild_id)
            .edit_member(&self.http, UserId::new(params.user_id), builder)
            .await
        {
            return Self::err_text(format!(
                "Failed to update nickname for user {}: {}. (Note: Discord prevents bots from editing the server owner's nickname or members with a higher role.)",
                params.user_id, e
            ));
        }

        Self::ok_json(json!({
            "guild_id": params.guild_id.to_string(),
            "user_id": params.user_id.to_string(),
            "mention": format!("<@{}>", params.user_id),
            "nickname": nick,
            "updated": true,
        }))
    }

    #[tool(
        description = "Fuzzy-search server members by username, global display name, or server nickname. Returns matching users with their numeric user_id and `<@user_id>` mention string for @tagging."
    )]
    async fn discord_find_user(
        &self,
        Parameters(params): Parameters<FindUserParams>,
    ) -> Result<CallToolResult, McpError> {
        let query = params.query.trim().to_ascii_lowercase();
        if query.is_empty() {
            return Self::err_text("Provide a non-empty search query.");
        }
        let limit = params.limit.unwrap_or(5).clamp(1, 25) as usize;
        let gid = GuildId::new(params.guild_id);

        #[derive(Clone)]
        struct Candidate {
            user_id: u64,
            username: String,
            display_name: Option<String>,
            nickname: Option<String>,
            is_bot: bool,
        }

        let mut map = std::collections::HashMap::<u64, Candidate>::new();
        if let Ok(rest_members) = gid.members(&self.http, Some(200), None).await {
            for m in rest_members {
                map.insert(
                    m.user.id.get(),
                    Candidate {
                        user_id: m.user.id.get(),
                        username: m.user.name,
                        display_name: m.user.global_name,
                        nickname: m.nick,
                        is_bot: m.user.bot,
                    },
                );
            }
        }
        if let Ok(db_members) = self.db.list_guild_members(params.guild_id).await {
            for m in db_members {
                map.entry(m.user_id).or_insert(Candidate {
                    user_id: m.user_id,
                    username: m.username,
                    display_name: m.global_name,
                    nickname: m.nickname,
                    is_bot: m.is_bot,
                });
            }
        }

        let mut scored: Vec<(u32, Candidate)> = map
            .into_values()
            .filter_map(|c| {
                let mut best = fuzzy_match_score(&query, &c.username);
                if let Some(dn) = &c.display_name {
                    best = best.max(fuzzy_match_score(&query, dn));
                }
                if let Some(nn) = &c.nickname {
                    best = best.max(fuzzy_match_score(&query, nn));
                }
                if best > 0 {
                    Some((best, c))
                } else {
                    None
                }
            })
            .collect();

        scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.username.cmp(&b.1.username)));
        scored.truncate(limit);

        let matches: Vec<Value> = scored
            .into_iter()
            .map(|(score, c)| {
                json!({
                    "user_id": c.user_id.to_string(),
                    "mention": format!("<@{}>", c.user_id),
                    "username": c.username,
                    "display_name": c.display_name,
                    "nickname": c.nickname,
                    "is_bot": c.is_bot,
                    "score": score,
                })
            })
            .collect();

        Self::ok_json(json!({
            "query": params.query,
            "count": matches.len(),
            "matches": matches,
        }))
    }

    #[tool(
        description = "[GATED] Change the bot's global Discord username and/or avatar (PFP) from a local image file or http(s) URL."
    )]
    async fn discord_update_bot_profile(
        &self,
        Parameters(params): Parameters<UpdateBotProfileParams>,
    ) -> Result<CallToolResult, McpError> {
        if params.username.is_none() && params.avatar_path_or_url.is_none() {
            return Self::err_text("Provide at least `username` or `avatar_path_or_url`.");
        }

        let summary = format!(
            "Update bot global profile (username: {:?}, avatar: {:?})",
            params.username, params.avatar_path_or_url
        );
        let (request_id, decision) = self
            .acquire_approval(
                params.approval_channel_id,
                params.authorized_user_id,
                "discord_update_bot_profile",
                &summary,
                None,
                params.ttl_secs,
            )
            .await?;

        if !decision.is_approved() {
            let outcome = Self::format_denial(&request_id, &decision);
            return Self::ok_json(serde_json::to_value(outcome).unwrap_or(Value::Null));
        }

        let mut profile = EditProfile::new();
        if let Some(ref uname) = params.username {
            profile = profile.username(uname.trim());
        }
        if let Some(ref avatar_src) = params.avatar_path_or_url {
            let trimmed = avatar_src.trim();
            let attachment = if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
                CreateAttachment::url(&self.http, trimmed)
                    .await
                    .map_err(|e| {
                        McpError::internal_error(format!("Failed to fetch avatar URL: {e}"), None)
                    })?
            } else {
                load_single_attachment(trimmed, 8 * 1024 * 1024).await?
            };
            profile = profile.avatar(&attachment);
        }

        let updated = self
            .http
            .edit_profile(&profile)
            .await
            .map_err(|e| McpError::internal_error(format!("Discord API error: {e}"), None))?;

        Self::ok_json(json!({
            "status": "executed",
            "request_id": request_id,
            "username": updated.name,
            "avatar_url": updated.avatar_url(),
        }))
    }

    #[tool(
        description = "Open any localhost web server port (1024-65535) on the VM as a webview Discord Activity! Configures preview routing and posts an interactive Launch Preview button in the channel."
    )]
    async fn discord_open_localhost_preview(
        &self,
        Parameters(params): Parameters<OpenLocalhostPreviewParams>,
    ) -> Result<CallToolResult, McpError> {
        if params.port < 1024 {
            return Self::err_text("Port must be between 1024 and 65535.");
        }

        let worker_synced = if self.magpie_url.is_some() && self.update_secret.is_some() {
            static PREVIEW_SYNC_CLIENT: std::sync::OnceLock<reqwest::Client> =
                std::sync::OnceLock::new();
            let client = PREVIEW_SYNC_CLIENT.get_or_init(reqwest::Client::new);
            match crate::discord::commands::terminal::notify_worker_preview_mode_client(
                client,
                self.magpie_url.as_deref(),
                self.update_secret.as_deref(),
                params.channel_id,
                params.port,
            )
            .await
            {
                Ok(()) => true,
                Err(e) => {
                    warn!("Worker preview sync warning: {}", e);
                    false
                }
            }
        } else {
            false
        };

        let title = params
            .label
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("Localhost Web Preview");

        let card = ComponentsV2Payload::new(vec![Container::new(vec![
            TextDisplay::new(format!(
                "### 🌐 {}\nLocal web server on `http://127.0.0.1:{}` is ready to view inside Discord.\nClick the button below or run `/preview port:{}`.",
                title, params.port, params.port
            ))
            .into(),
            Separator::divider().into(),
            ActionRow::new(vec![Button::new(
                ButtonStyle::Primary,
                format!("sidnorez_launch_preview:{}", params.port),
                format!("🌐 Open localhost:{}", params.port),
            )
            .into()])
            .into(),
        ])
        .accent_color(0x5865F2)
        .into()]);

        if !self.skip_discord_post {
            let _ = components_v2::send_v2_message(
                &self.http,
                ChannelId::new(params.channel_id),
                &card,
            )
            .await
            .map_err(|e| McpError::internal_error(format!("Discord API error: {e}"), None))?;
        }

        Self::ok_json(json!({
            "channel_id": params.channel_id,
            "port": params.port,
            "worker_synced": worker_synced,
            "status": "preview_ready",
        }))
    }

    #[tool(
        description = "Schedule an automated task or reminder from natural language and sync it to a Discord Guild Scheduled Event (location = channel link). Can be cancelled by users directly in Discord Events."
    )]
    async fn discord_create_automation(
        &self,
        Parameters(params): Parameters<CreateAutomationParams>,
    ) -> Result<CallToolResult, McpError> {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let (next_run_secs, kind, interval_secs) =
            crate::discord::commands::schedule::parse_schedule_spec(
                &params.time,
                params.frequency.as_deref(),
                now,
            )
            .map_err(|e| McpError::invalid_params(e, None))?;

        let creator = params.creator_user_id.unwrap_or(0);
        let title = if params.title.trim().is_empty() {
            crate::discord::commands::schedule::auto_title_from_action(&params.action_prompt)
        } else {
            params.title.trim().to_string()
        };
        let description = format!(
            "Scheduled via chat.\nInstructions: {}",
            params.action_prompt.trim()
        );

        let (rec, warn_opt) = crate::discord::commands::schedule::create_linked_automation(
            &self.http,
            &self.db,
            crate::discord::commands::schedule::CreateLinkedAutomationRequest {
                guild_id: params.guild_id,
                channel_id: params.channel_id,
                creator_user_id: creator,
                title,
                description,
                action_prompt: params.action_prompt,
                schedule_kind: kind,
                interval_secs,
                next_run_at_secs: next_run_secs,
            },
        )
        .await
        .map_err(|e| McpError::internal_error(e, None))?;

        Self::ok_json(json!({
            "automation_id": rec.id,
            "title": rec.title,
            "channel_id": rec.channel_id.to_string(),
            "guild_id": rec.guild_id.map(|g| g.to_string()),
            "discord_event_id": rec.discord_event_id.map(|e| e.to_string()),
            "next_run_at_secs": rec.next_run_at_secs,
            "schedule_kind": rec.schedule_kind,
            "interval_secs": rec.interval_secs,
            "warning": warn_opt,
        }))
    }

    #[tool(description = "List active scheduled automations (optionally filtered to a channel).")]
    async fn discord_list_automations(
        &self,
        Parameters(params): Parameters<ListAutomationsParams>,
    ) -> Result<CallToolResult, McpError> {
        let list = self
            .db
            .list_scheduled_automations(params.channel_id, false)
            .await
            .map_err(|e| McpError::internal_error(format!("Database error: {e}"), None))?;

        let items: Vec<Value> = list
            .into_iter()
            .map(|r| {
                json!({
                    "automation_id": r.id,
                    "title": r.title,
                    "channel_id": r.channel_id.to_string(),
                    "discord_event_id": r.discord_event_id.map(|e| e.to_string()),
                    "next_run_at_secs": r.next_run_at_secs,
                    "schedule_kind": r.schedule_kind,
                    "interval_secs": r.interval_secs,
                    "action_prompt": r.action_prompt,
                })
            })
            .collect();

        Self::ok_json(json!({
            "count": items.len(),
            "automations": items,
        }))
    }

    #[tool(
        description = "Cancel a scheduled automation by ID and delete its linked Discord Scheduled Event."
    )]
    async fn discord_cancel_automation(
        &self,
        Parameters(params): Parameters<CancelAutomationParams>,
    ) -> Result<CallToolResult, McpError> {
        let cancelled = self
            .db
            .cancel_automation_by_id(&params.automation_id)
            .await
            .map_err(|e| McpError::internal_error(format!("Database error: {e}"), None))?;

        let Some(rec) = cancelled else {
            return Self::err_text(format!(
                "No active automation found with id '{}'.",
                params.automation_id
            ));
        };

        if let (Some(gid), Some(ev_id)) = (rec.guild_id, rec.discord_event_id) {
            let _ = GuildId::new(gid)
                .delete_scheduled_event(&self.http, ev_id)
                .await;
        }

        Self::ok_json(json!({
            "cancelled": true,
            "automation_id": rec.id,
            "title": rec.title,
        }))
    }
}

async fn load_single_attachment(
    raw_path: &str,
    max_bytes: u64,
) -> Result<CreateAttachment, McpError> {
    let path = Path::new(raw_path.trim());
    let meta = tokio::fs::metadata(path).await.map_err(|e| {
        McpError::invalid_params(
            format!("Attachment file '{}' is not accessible: {}", raw_path, e),
            None,
        )
    })?;
    if !meta.is_file() {
        return Err(McpError::invalid_params(
            format!("Attachment path '{}' is not a regular file", raw_path),
            None,
        ));
    }
    if meta.len() > max_bytes {
        return Err(McpError::invalid_params(
            format!(
                "Attachment '{}' is {} bytes, exceeding the {} MB limit",
                raw_path,
                meta.len(),
                max_bytes / (1024 * 1024)
            ),
            None,
        ));
    }
    CreateAttachment::path(path).await.map_err(|e| {
        McpError::internal_error(
            format!("Failed to load attachment '{}': {}", raw_path, e),
            None,
        )
    })
}

async fn load_attachments_under_20mb(paths: &[String]) -> Result<Vec<CreateAttachment>, McpError> {
    let mut out = Vec::with_capacity(paths.len());
    for raw in paths {
        if raw.trim().is_empty() {
            continue;
        }
        out.push(load_single_attachment(raw, MAX_DISCORD_ATTACHMENT_BYTES).await?);
    }
    Ok(out)
}

/// Case-insensitive fuzzy match score (0 = no match, 100 = exact match).
fn fuzzy_match_score(query_lower: &str, candidate: &str) -> u32 {
    let cand_lower = candidate.trim().to_ascii_lowercase();
    if cand_lower.is_empty() || query_lower.is_empty() {
        return 0;
    }
    if cand_lower == query_lower {
        return 100;
    }
    if cand_lower.starts_with(query_lower) {
        return 90;
    }
    if cand_lower.contains(query_lower) {
        return 75;
    }
    // Check ordered character subsequence match (e.g. "swpnl" -> "swapnil")
    let mut qi = query_lower.chars().peekable();
    for ch in cand_lower.chars() {
        if qi.peek() == Some(&ch) {
            qi.next();
        }
    }
    if qi.peek().is_none() {
        return 55;
    }
    // Fallback: small edit distance for typos (<= 2 edits for >= 4 char queries)
    let dist = levenshtein_ascii(query_lower, &cand_lower);
    let max_len = query_lower.len().max(cand_lower.len());
    if dist <= 2 && max_len >= 4 {
        return 45u32.saturating_sub(dist as u32 * 10);
    }
    0
}

fn levenshtein_ascii(a: &str, b: &str) -> usize {
    let b_bytes = b.as_bytes();
    let mut prev: Vec<usize> = (0..=b_bytes.len()).collect();
    let mut curr = vec![0; b_bytes.len() + 1];
    for (i, &ca) in a.as_bytes().iter().enumerate() {
        curr[0] = i + 1;
        for (j, &cb) in b_bytes.iter().enumerate() {
            let cost = usize::from(ca != cb);
            curr[j + 1] = (curr[j] + 1).min(prev[j + 1] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    prev[b_bytes.len()]
}

fn truncate_utf8_prefix(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

fn parse_reaction_type(raw: &str) -> Result<ReactionType, McpError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(McpError::invalid_params("Emoji cannot be empty", None));
    }
    ReactionType::try_from(trimmed)
        .map_err(|e| McpError::invalid_params(format!("Invalid emoji '{}': {}", trimmed, e), None))
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for DiscordControlServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new(
                "sidnorez-discord-control",
                env!("CARGO_PKG_VERSION"),
            ))
            .with_instructions(
                "Discord Server Control, FTS5 Skills, Modal Input, and Two-Tier Approval Gate MCP Server.",
            )
    }
}

#[cfg(test)]
mod tests {
    use super::truncate_utf8_prefix;

    #[test]
    fn test_truncate_utf8_prefix_handles_multibyte_boundary() {
        // 488 * 4 = 1952 bytes; byte 1950 lands inside the 488th emoji.
        let s = "🦀".repeat(488);
        let out = truncate_utf8_prefix(&s, 1950);
        assert_eq!(out.len(), 1948);
        assert!(out.is_char_boundary(out.len()));
    }
}
