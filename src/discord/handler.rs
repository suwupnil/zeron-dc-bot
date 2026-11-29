use crate::bridge::{is_authorized_actor, now_epoch_ms, ApprovalDecision};
use crate::dashboard::DashboardEvent;
use crate::db::NewMessage;
use crate::discord::commands::{
    close, effort, help, interrupt, magpie, mcp, memory, model, open, resume, skills, spawn,
    status, terminal,
};
use crate::discord::components_v2;
use crate::discord::formatter::MessageChunker;
use crate::discord::topic;
use crate::state::{AppState, SessionOrigin};
use serenity::all::{
    ActionRowComponent, ActivityData, Channel, ChannelType, ComponentInteraction, Context,
    CreateActionRow, CreateInputText, CreateInteractionResponse, CreateInteractionResponseMessage,
    CreateMessage, CreateModal, EventHandler, GuildChannel, GuildId, InputTextStyle, Interaction,
    Message, ModalInteraction, Ready,
};
use std::collections::HashMap;
use tracing::{debug, error, info, warn};

fn extract_text_only(raw_content: &str) -> String {
    let mut words = Vec::new();
    for word in raw_content.split_whitespace() {
        let lower = word.to_lowercase();
        if lower.starts_with("http://") || lower.starts_with("https://") {
            let is_media_url = lower.contains("cdn.discordapp.com/attachments")
                || lower.contains("media.discordapp.net/attachments")
                || lower.contains("tenor.com")
                || lower.contains("giphy.com")
                || lower.ends_with(".png")
                || lower.ends_with(".jpg")
                || lower.ends_with(".jpeg")
                || lower.ends_with(".gif")
                || lower.ends_with(".webp")
                || lower.ends_with(".mp4")
                || lower.ends_with(".webm")
                || lower.ends_with(".mov");
            if is_media_url {
                continue;
            }
        }
        words.push(word);
    }
    words.join(" ")
}

fn format_media_summary(attachments: &[crate::media::MediaAttachment]) -> Option<String> {
    if attachments.is_empty() {
        return None;
    }
    let mut images = 0;
    let mut audio = 0;
    let mut files = 0;
    for att in attachments {
        match att {
            crate::media::MediaAttachment::Image { .. } => images += 1,
            crate::media::MediaAttachment::Audio { .. } => audio += 1,
            crate::media::MediaAttachment::File { .. } => files += 1,
        }
    }
    let mut parts = Vec::new();
    if images > 0 {
        parts.push(format!(
            "{} {}",
            images,
            if images == 1 { "image" } else { "images" }
        ));
    }
    if audio > 0 {
        parts.push(format!(
            "{} {}",
            audio,
            if audio == 1 {
                "voice note"
            } else {
                "voice notes"
            }
        ));
    }
    if files > 0 {
        parts.push(format!(
            "{} {}",
            files,
            if files == 1 { "file" } else { "files" }
        ));
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join(", "))
    }
}

pub struct Handler {
    pub state: AppState,
    pub http_client: reqwest::Client,
}

impl Handler {
    pub fn new(state: AppState) -> Self {
        Self {
            state,
            http_client: reqwest::Client::new(),
        }
    }
}

#[serenity::async_trait]
impl EventHandler for Handler {
    async fn ready(&self, ctx: Context, ready: Ready) {
        info!(
            "Logged in to Discord as: {} (ID: {})",
            ready.user.name, ready.user.id
        );

        ctx.set_activity(Some(ActivityData::watching("Zeron AI sessions")));

        let commands = vec![
            spawn::register(),
            close::register(),
            resume::register(),
            model::register(),
            effort::register(),
            skills::register(),
            mcp::register(),
            magpie::register(),
            terminal::register(),
            open::register(),
            memory::register(),
            status::register(),
            interrupt::register(),
            help::register(),
        ];

        let joined_guilds: Vec<u64> = ready.guilds.iter().map(|g| g.id.get()).collect();
        info!(
            "Bot is currently in {} guild(s): {:?}",
            joined_guilds.len(),
            joined_guilds
        );

        if let Some(guild_id_u64) = self.state.config.guild_id {
            let guild_id = GuildId::new(guild_id_u64);
            if !joined_guilds.is_empty() && !joined_guilds.contains(&guild_id_u64) {
                warn!(
                    "Configured GUILD_ID ({}) is NOT in joined guilds {:?}. Please verify bot membership.",
                    guild_id_u64, joined_guilds
                );
            }

            info!(
                "Registering slash commands for development Guild: {}",
                guild_id
            );
            match guild_id.set_commands(&ctx.http, commands.clone()).await {
                Ok(registered) => {
                    info!(
                        "Registered {} guild slash commands successfully",
                        registered.len()
                    );
                }
                Err(e) => {
                    error!(
                        "Failed to register guild slash commands: {}. Attempting global registration fallback...",
                        e
                    );
                    match serenity::all::Command::set_global_commands(&ctx.http, commands).await {
                        Ok(registered) => {
                            info!(
                                "Registered {} global slash commands as fallback",
                                registered.len()
                            );
                        }
                        Err(ge) => {
                            error!("Failed to register global slash commands: {}", ge);
                        }
                    }
                }
            }
        } else {
            info!("Registering slash commands globally...");
            match serenity::all::Command::set_global_commands(&ctx.http, commands).await {
                Ok(registered) => {
                    info!(
                        "Registered {} global slash commands successfully",
                        registered.len()
                    );
                }
                Err(e) => {
                    error!("Failed to register global slash commands: {}", e);
                }
            }
        }
    }

    // Do NOT listen for channel creations: sessions are only spawned via /spawn or when @tagged.

    async fn thread_create(&self, ctx: Context, thread: GuildChannel) {
        let thread_id = thread.id.get();
        let parent_id = match thread.parent_id {
            Some(pid) => pid.get(),
            None => {
                warn!(
                    "Thread {} has no parent_id; skipping side chat creation",
                    thread_id
                );
                return;
            }
        };

        // Only fork side chat if parent channel has an active project session (/spawn)
        let parent_session = match self.state.get_session(parent_id).await {
            Some(s) if !s.is_closed => s,
            _ => {
                debug!(
                    "Parent channel {} has no active session; skipping side chat for thread {}",
                    parent_id, thread_id
                );
                return;
            }
        };

        if parent_session.origin != SessionOrigin::Spawn {
            debug!(
                "Parent session in channel {} is casual (@tag); skipping side chat for thread {}",
                parent_id, thread_id
            );
            return;
        }

        info!(
            "New Discord thread detected: '{}' ({}) under parent project channel {}",
            thread.name, thread_id, parent_id
        );

        let guild_id = thread.guild_id.get();

        match self
            .state
            .get_or_create_thread_session(thread_id, &thread.name, parent_id, None, Some(guild_id))
            .await
        {
            Ok(session) => {
                info!(
                    "Forked Zeron side chat {} for thread '{}' (parent: {:?})",
                    session.chat_id, thread.name, session.parent_chat_id
                );

                let intro = format!(
                    "🧵 **Zeron Side Chat Initialized**\n\
                     - **Side Chat ID:** `{}`\n\
                     - **Parent Chat ID:** `{}`\n\
                     - **Working Directory:** `{}`\n\
                     This thread branches context from the parent channel. You can test changes, run tasks, and explore code here without polluting the main channel's session.",
                    session.chat_id,
                    session.parent_chat_id.as_deref().unwrap_or("unknown"),
                    session.project_dir
                );

                let _ = thread
                    .id
                    .send_message(&ctx.http, CreateMessage::new().content(intro))
                    .await;
            }
            Err(e) => {
                error!("Failed to fork side chat for thread {}: {}", thread.name, e);
            }
        }
    }

    async fn interaction_create(&self, ctx: Context, interaction: Interaction) {
        match interaction {
            Interaction::Command(command) => {
                let cmd_name = command.data.name.as_str();
                info!(
                    "Received slash command /{} from user {} ({}) in channel {}",
                    cmd_name, command.user.name, command.user.id, command.channel_id
                );
                let start_time = std::time::Instant::now();

                // Requirement 4: Don't allow any command other than /spawn, /resume, /help, /magpie, /terminal, /launch, /open, /memory if no zeron session is linked
                let requires_session = !matches!(
                    cmd_name,
                    "spawn"
                        | "resume"
                        | "help"
                        | "magpie"
                        | "terminal"
                        | "launch"
                        | "open"
                        | "memory"
                );
                if requires_session {
                    let channel_id = command.channel_id.get();
                    let existing_session = self.state.get_session(channel_id).await;
                    let has_active_session =
                        existing_session.as_ref().is_some_and(|s| !s.is_closed);

                    if !has_active_session {
                        let resp = serenity::all::CreateInteractionResponseMessage::new()
                            .content(
                                "❌ No active Zeron session linked with this channel.\n\
                                 Please use `/spawn <directory>` to start a new session or `/resume [session_id]` to resume one.",
                            )
                            .ephemeral(true);
                        let _ = command
                            .create_response(
                                &ctx.http,
                                serenity::all::CreateInteractionResponse::Message(resp),
                            )
                            .await;
                        return;
                    }
                }

                let res = match cmd_name {
                    "spawn" => spawn::run(&ctx, &command, &self.state).await,
                    "close" => close::run(&ctx, &command, &self.state).await,
                    "resume" => resume::run(&ctx, &command, &self.state).await,
                    "model" => model::run(&ctx, &command, &self.state).await,
                    "effort" => effort::run(&ctx, &command, &self.state).await,
                    "skills" => skills::run(&ctx, &command, &self.state).await,
                    "mcp" => mcp::run(&ctx, &command, &self.state).await,
                    "magpie" => magpie::run(&ctx, &command, &self.state).await,
                    "terminal" | "launch" => terminal::run(&ctx, &command, &self.state).await,
                    "open" => open::run(&ctx, &command, &self.state).await,
                    "memory" => memory::run(&ctx, &command, &self.state).await,
                    "status" => status::run(&ctx, &command, &self.state).await,
                    "interrupt" => interrupt::run(&ctx, &command, &self.state).await,
                    "help" => help::run(&ctx, &command).await,
                    _ => {
                        warn!("Unknown slash command: /{}", cmd_name);
                        let resp = serenity::all::CreateInteractionResponseMessage::new()
                            .content(format!("❌ Unknown command: `/{}`", cmd_name))
                            .ephemeral(true);
                        let _ = command
                            .create_response(
                                &ctx.http,
                                serenity::all::CreateInteractionResponse::Message(resp),
                            )
                            .await;
                        Ok(())
                    }
                };

                let elapsed = start_time.elapsed();
                if let Err(e) = res {
                    error!(
                        "Error executing slash command /{} after {:?}: {}",
                        cmd_name, elapsed, e
                    );
                    let err_text = format!("❌ Command `/{}` failed: {}", cmd_name, e);
                    // Try to edit deferred response first
                    let edit = serenity::all::EditInteractionResponse::new().content(&err_text);
                    if let Err(edit_err) = command.edit_response(&ctx.http, edit).await {
                        debug!(
                            "edit_response failed ({}), attempting create_response fallback...",
                            edit_err
                        );
                        let resp = serenity::all::CreateInteractionResponseMessage::new()
                            .content(err_text)
                            .ephemeral(true);
                        let _ = command
                            .create_response(
                                &ctx.http,
                                serenity::all::CreateInteractionResponse::Message(resp),
                            )
                            .await;
                    }
                } else {
                    info!(
                        "Slash command /{} completed successfully in {:?}",
                        cmd_name, elapsed
                    );
                }
            }

            Interaction::Autocomplete(autocomplete) => {
                let cmd_name = autocomplete.data.name.as_str();
                debug!("Handling autocomplete for command: /{}", cmd_name);

                let res = match cmd_name {
                    "spawn" => spawn::autocomplete(&ctx, &autocomplete, &self.state).await,
                    "model" => model::autocomplete(&ctx, &autocomplete, &self.state).await,
                    "effort" => effort::autocomplete(&ctx, &autocomplete, &self.state).await,
                    "terminal" => terminal::autocomplete(&ctx, &autocomplete, &self.state).await,
                    _ => Ok(()),
                };

                if let Err(e) = res {
                    warn!("Autocomplete error for /{}: {}", cmd_name, e);
                }
            }

            Interaction::Component(component) => {
                self.handle_component_interaction(&ctx, &component).await;
            }

            Interaction::Modal(modal) => {
                self.handle_modal_interaction(&ctx, &modal).await;
            }

            _ => {}
        }
    }

    async fn message(&self, ctx: Context, msg: Message) {
        // Ignore messages sent by bots, unless allowed by the modular bot-tester harness
        if msg.author.bot && !crate::test_harness::should_allow_bot_message(&ctx, &msg).await {
            return;
        }
        if crate::test_harness::try_handle_command(&ctx, &msg, &self.state).await {
            return;
        }

        let content = msg.content.trim();
        let has_attachments = !msg.attachments.is_empty() || !msg.sticker_items.is_empty();
        if content.is_empty() && !has_attachments {
            return;
        }

        let bot_user_id = ctx.cache.current_user().id;
        let is_mentioned = msg.mentions.iter().any(|u| u.id == bot_user_id);

        // Check if message is a Discord reply to the bot
        let is_reply_to_bot = if let Some(ref r) = msg.referenced_message {
            r.author.id == bot_user_id
        } else if let Some(ref mref) = msg.message_reference {
            if let Some(msg_id) = mref.message_id {
                ctx.http
                    .get_message(msg.channel_id, msg_id)
                    .await
                    .map(|m| m.author.id == bot_user_id)
                    .unwrap_or(false)
            } else {
                false
            }
        } else {
            false
        };

        let is_explicit = is_mentioned || is_reply_to_bot;
        let channel_id = msg.channel_id.get();

        // Check for video attachments: videos are explicitly out of scope.
        if crate::media::has_video_attachments(&msg) {
            warn!(
                "Message from {} contains video attachments which are out of scope",
                msg.author.name
            );
            if is_explicit {
                let _ = msg
                    .reply(
                        &ctx.http,
                        "⚠️ Video inputs are currently out of scope. Please send images, voice notes, or documents.",
                    )
                    .await;
            }
            return;
        }

        // Extract attachments and build media summary
        let attachments =
            match crate::media::extract_attachments(&msg, &self.state.config, &self.http_client)
                .await
            {
                Ok(atts) => atts,
                Err(e) => {
                    warn!(
                        "Failed to extract attachments from message {}: {}",
                        msg.id, e
                    );
                    Vec::new()
                }
            };

        let media_summary = format_media_summary(&attachments);

        // Check channel type
        let channel_info = msg.channel_id.to_channel(&ctx.http).await.ok();
        let (channel_name, is_thread, parent_channel_id) = match &channel_info {
            Some(Channel::Guild(gc)) => {
                let is_th = matches!(
                    gc.kind,
                    ChannelType::PublicThread
                        | ChannelType::PrivateThread
                        | ChannelType::NewsThread
                );
                (gc.name.clone(), is_th, gc.parent_id.map(|p| p.get()))
            }
            _ => ("chat".to_string(), false, None),
        };

        let existing_session = self.state.get_session(channel_id).await;
        let is_active = existing_session.as_ref().is_some_and(|s| !s.is_closed);

        // If channel is not currently active / monitored
        if !is_active {
            if is_mentioned && !is_thread {
                // Requirement 2a: bot is tagged for the first time in a chat (or after /close)
                // Spawns a casual archived session without any project.
                let guild_id = msg.guild_id.map(|g| g.get());
                info!(
                    "Spawning casual Zeron session for channel #{} due to @tag mention",
                    channel_name
                );
                if let Err(e) = self
                    .state
                    .spawn_tag_session(channel_id, &channel_name, guild_id)
                    .await
                {
                    error!("Failed to spawn casual tag session: {}", e);
                    let _ = msg
                        .reply(
                            &ctx.http,
                            format!("❌ Failed to initialize chat session: {}", e),
                        )
                        .await;
                    return;
                }
                // Update channel topic with model name on the first line
                let _ = topic::update_channel_topic(&ctx, channel_id, &self.state).await;
            } else {
                // Not mentioned or thread without session: do not monitor or respond
                return;
            }
        }

        // If channel IS active, but bot was NOT explicitly mentioned or replied-to:
        // Use the decision model (Cloudflare Workers AI or heuristic fallback)
        if is_active && !is_explicit {
            // Fetch last 10 messages from channel (excluding media, only sending text part)
            let get_msgs = serenity::all::GetMessages::new().limit(10);
            let history = msg
                .channel_id
                .messages(&ctx.http, get_msgs)
                .await
                .unwrap_or_default();

            let mut context_msgs: Vec<(String, String)> = Vec::new();
            for m in history.into_iter().rev() {
                let text_only = extract_text_only(&m.content);
                if !text_only.is_empty() {
                    context_msgs.push((m.author.name, text_only));
                }
            }

            let context_refs: Vec<(&str, &str)> = context_msgs
                .iter()
                .map(|(a, t)| (a.as_str(), t.as_str()))
                .collect();

            let text_content = extract_text_only(content);
            let bot_name = ctx.cache.current_user().name.clone();
            let should_respond = self
                .state
                .decision
                .should_respond_with_media(
                    &context_refs,
                    &text_content,
                    Some(&bot_name),
                    media_summary.as_deref(),
                )
                .await;

            if !should_respond {
                debug!(
                    "Decision model determined bot should not respond in channel {}",
                    channel_id
                );
                return;
            }
        }

        // Clean user prompt
        let clean_prompt = if is_mentioned {
            let mention_str = format!("<@{}>", bot_user_id);
            let mention_nick_str = format!("<@!{}>", bot_user_id);
            content
                .replace(&mention_str, "")
                .replace(&mention_nick_str, "")
                .trim()
                .to_string()
        } else if content.starts_with(&self.state.config.command_prefix) {
            content
                .trim_start_matches(&self.state.config.command_prefix)
                .trim()
                .to_string()
        } else {
            content.to_string()
        };

        let clean_text_prompt = extract_text_only(&clean_prompt);
        if clean_text_prompt.is_empty() && attachments.is_empty() {
            return;
        }

        // Retrieve or fork session for this channel or thread
        let guild_id = msg.guild_id.map(|g| g.get());
        let session = if is_thread {
            let parent_id = parent_channel_id.unwrap_or(channel_id);
            match self
                .state
                .get_or_create_thread_session(channel_id, &channel_name, parent_id, None, guild_id)
                .await
            {
                Ok(s) => s,
                Err(e) => {
                    let _ = msg
                        .reply(&ctx.http, format!("❌ Thread session unavailable: {}", e))
                        .await;
                    return;
                }
            }
        } else {
            match self.state.get_session(channel_id).await {
                Some(s) if !s.is_closed => s,
                _ => return,
            }
        };

        let is_first_tag_turn =
            session.origin == SessionOrigin::Tag && session.created_at == session.last_active_at;
        let handoff_context_opt = self.state.take_handoff_context(channel_id).await;
        self.state.touch_session(channel_id).await;

        let typing = msg.channel_id.start_typing(&ctx.http);

        info!(
            "Routing message from {} to Zeron session {} (origin: {:?}, kind: {}, attachments: {})",
            msg.author.name,
            session.chat_id,
            session.origin,
            session.kind,
            attachments.len()
        );

        let assembled_prompt = crate::media::prompt::build_zeron_prompt(
            &clean_text_prompt,
            &attachments,
            &msg.author.name,
        );

        let formatted_user_msg = if let Some(handoff) = handoff_context_opt {
            // If the user recently switched models, inject the handoff context
            format!(
                "{}\n\n[Current User Message]:\n{}",
                handoff, assembled_prompt
            )
        } else if is_first_tag_turn {
            format!(
                "[System instruction: Be conversational, natural and human-like. Do not use rigid formatting, bulleted lists, headers, or robotic grammar. Look like human generated, and send concise messages only unless asked otherwise.]\n\n{}",
                assembled_prompt
            )
        } else {
            assembled_prompt.clone()
        };

        // Send through BackendRouter and forward streaming events to Dashboard + throttled Discord progress card
        let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
        let dash_tx = self.state.dashboard_events.clone();
        let progress_http = ctx.http.clone();
        let progress_channel = msg.channel_id;
        let forward_handle = tokio::spawn(async move {
            use crate::agent::AgentEvent;
            let mut ticker = tokio::time::interval(std::time::Duration::from_millis(1200));
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            let mut status_msg_id: Option<serenity::all::MessageId> = None;
            let mut phase = "Thinking...".to_string();
            let mut tool_log: Vec<String> = Vec::new();
            let mut dirty = false;
            let started = std::time::Instant::now();

            loop {
                tokio::select! {
                    maybe_ev = event_rx.recv() => {
                        let Some(event) = maybe_ev else { break; };
                        match &event {
                            AgentEvent::ReasoningDelta(_) => {
                                if phase != "Reasoning..." {
                                    phase = "Reasoning...".to_string();
                                    dirty = true;
                                }
                            }
                            AgentEvent::TextDelta(_) => {
                                if phase != "Drafting reply..." {
                                    phase = "Drafting reply...".to_string();
                                    dirty = true;
                                }
                            }
                            AgentEvent::ToolCallStarted { name, args_preview, .. } => {
                                let preview: String = args_preview.chars().take(60).collect();
                                phase = format!("Running `{}`", name);
                                tool_log.push(format!("⏳ `{}` {}", name, preview));
                                if tool_log.len() > 5 {
                                    tool_log.remove(0);
                                }
                                dirty = true;
                            }
                            AgentEvent::ToolCallFinished { name, ok, .. } => {
                                let icon = if *ok { "✅" } else { "❌" };
                                tool_log.push(format!("{} `{}`", icon, name));
                                if tool_log.len() > 5 {
                                    tool_log.remove(0);
                                }
                                dirty = true;
                            }
                            AgentEvent::StatusNote(note) => {
                                phase = note.clone();
                                dirty = true;
                            }
                        }
                        let _ = dash_tx.send(DashboardEvent::AgentEvent { channel_id, event });
                    }
                    _ = ticker.tick(), if dirty => {
                        dirty = false;
                        let elapsed = started.elapsed().as_secs();
                        let body = if tool_log.is_empty() {
                            format!("**{}** ({}s)", phase, elapsed)
                        } else {
                            format!("**{}** ({}s)\n{}", phase, elapsed, tool_log.join("\n"))
                        };
                        let builder = serenity::all::CreateMessage::new().content(&body);
                        match status_msg_id {
                            None => {
                                if let Ok(sent) = progress_channel.send_message(&progress_http, builder).await {
                                    status_msg_id = Some(sent.id);
                                }
                            }
                            Some(mid) => {
                                let edit = serenity::all::EditMessage::new().content(&body);
                                let _ = progress_channel.edit_message(&progress_http, mid, edit).await;
                            }
                        }
                    }
                }
            }
            status_msg_id
        });

        let send_res = self
            .state
            .router
            .send_turn(&session, &formatted_user_msg, event_tx)
            .await;

        let progress_msg_id = forward_handle.await.ok().flatten();
        if let Some(mid) = progress_msg_id {
            let _ = msg.channel_id.delete_message(&ctx.http, mid).await;
        }
        drop(typing);

        match send_res {
            Ok(output) => {
                let is_spawn_origin = session.origin == SessionOrigin::Spawn;
                let mut reply_text = output.reply;
                let mut reasoning_opt = output
                    .reasoning
                    .map(|r| r.trim().to_string())
                    .filter(|r| !r.is_empty());

                // For Zeron MCP backend, fetch latest assistant reasoning/text if reasoning wasn't inline
                if is_spawn_origin
                    && reasoning_opt.is_none()
                    && !session.harness.eq_ignore_ascii_case("rig")
                {
                    if let Ok(records) = self.state.router.read_history(&session, 5).await {
                        let mut assistant_texts = Vec::new();
                        for m in records.iter().rev() {
                            if m.role == "assistant" {
                                if reasoning_opt.is_none() {
                                    if let Some(ref r) = m.reasoning {
                                        let trimmed_r = r.trim();
                                        if !trimmed_r.is_empty() {
                                            reasoning_opt = Some(trimmed_r.to_string());
                                        }
                                    }
                                }
                                if !m.content.trim().is_empty() {
                                    assistant_texts.push(m.content.clone());
                                }
                            } else if m.role == "user" {
                                break;
                            }
                        }
                        if reply_text.trim().is_empty() && !assistant_texts.is_empty() {
                            assistant_texts.reverse();
                            reply_text = assistant_texts.join("\n\n");
                        }
                    }
                }

                // Requirement 5: show thought process in Discord only in chats spawned by /spawn
                // All thought lines prefixed with -# so that it appears small in Discord
                let mut full_output = String::new();
                if is_spawn_origin {
                    if let Some(ref reasoning) = reasoning_opt {
                        let mut last_blank = false;
                        for line in reasoning.lines() {
                            let l = line.trim();
                            if l.is_empty() {
                                if !last_blank && !full_output.is_empty() {
                                    full_output.push('\n');
                                    last_blank = true;
                                }
                            } else {
                                full_output.push_str(&format!("-# {}\n", l));
                                last_blank = false;
                            }
                        }
                        if !full_output.ends_with("\n\n") {
                            full_output.push('\n');
                        }
                    }
                }
                full_output.push_str(&reply_text);

                if full_output.trim().is_empty() {
                    full_output = "*(Done)*".to_string();
                }

                let can_reference = matches!(
                    msg.kind,
                    serenity::all::MessageType::Regular | serenity::all::MessageType::InlineReply
                );

                let mut first_sent_msg_id: Option<u64> = None;
                let chunks = MessageChunker::split_message(&full_output, 1950);
                for (i, chunk) in chunks.iter().enumerate() {
                    if chunk.trim().is_empty() {
                        continue;
                    }
                    let mut create_msg = CreateMessage::new().content(chunk);
                    if i == 0 && can_reference {
                        create_msg = create_msg.reference_message(&msg);
                    }
                    match msg.channel_id.send_message(&ctx.http, create_msg).await {
                        Ok(sent) => {
                            if first_sent_msg_id.is_none() {
                                first_sent_msg_id = Some(sent.id.get());
                            }
                        }
                        Err(e) => {
                            warn!("Failed to send Discord reply with reference: {}. Retrying without reference...", e);
                            let fallback_msg = CreateMessage::new().content(chunk);
                            match msg.channel_id.send_message(&ctx.http, fallback_msg).await {
                                Ok(sent) => {
                                    if first_sent_msg_id.is_none() {
                                        first_sent_msg_id = Some(sent.id.get());
                                    }
                                }
                                Err(fe) => {
                                    error!("Failed to send Discord reply chunk: {}", fe);
                                }
                            }
                        }
                    }
                }

                // Persist user & assistant messages in SQLite for multi-turn memory, handoff, and Dashboard transcripts
                let tool_calls_json = if output.tool_calls.is_empty() {
                    None
                } else {
                    serde_json::to_string(&output.tool_calls).ok()
                };
                if let Err(e) = self
                    .state
                    .db
                    .append_message(NewMessage {
                        channel_id,
                        chat_id: &session.chat_id,
                        role: "user",
                        author_name: Some(&msg.author.name),
                        content: &assembled_prompt,
                        reasoning: None,
                        tool_calls_json: None,
                        attachments_json: None,
                        discord_message_id: Some(msg.id.get()),
                        created_at: None,
                    })
                    .await
                {
                    warn!("Failed to persist user message in SQLite: {}", e);
                }
                let persisted_reply = if reply_text.trim().is_empty() {
                    "*(Done)*"
                } else {
                    reply_text.as_str()
                };
                if let Err(e) = self
                    .state
                    .db
                    .append_message(NewMessage {
                        channel_id,
                        chat_id: &session.chat_id,
                        role: "assistant",
                        author_name: Some("Zeron"),
                        content: persisted_reply,
                        reasoning: reasoning_opt.as_deref(),
                        tool_calls_json: tool_calls_json.as_deref(),
                        attachments_json: None,
                        discord_message_id: first_sent_msg_id,
                        created_at: None,
                    })
                    .await
                {
                    warn!("Failed to persist assistant message in SQLite: {}", e);
                }
            }
            Err(e) => {
                error!("Agent send_turn error: {}", e);
                let err_msg = format!(
                    "⚠️ **Agent Error:** {}\nPlease verify your configured backend (Zeron or Magpie) is running.",
                    e
                );
                let _ = msg.reply(&ctx.http, err_msg).await;
            }
        }
    }
}

impl Handler {
    async fn handle_component_interaction(&self, ctx: &Context, component: &ComponentInteraction) {
        let custom_id = component.data.custom_id.as_str();
        let actor_id = component.user.id.get();
        let is_guild_moderator = component
            .member
            .as_ref()
            .and_then(|m| m.permissions)
            .is_some_and(|p| p.manage_guild() || p.administrator());

        if let Some(id) = custom_id
            .strip_prefix("v2:approve:")
            .or_else(|| custom_id.strip_prefix("v2:deny:"))
        {
            let approved = custom_id.starts_with("v2:approve:");
            match self
                .state
                .bridge
                .resolve_approval(id, actor_id, is_guild_moderator, approved, None)
                .await
            {
                Ok(req) => {
                    let decision = if approved {
                        ApprovalDecision::Approved {
                            resolved_by: actor_id,
                        }
                    } else {
                        ApprovalDecision::Denied {
                            resolved_by: actor_id,
                            reason: None,
                        }
                    };
                    let updated = components_v2::build_approval_card(&req, Some(&decision));
                    if let Err(e) = components_v2::update_v2_interaction(
                        &ctx.http,
                        component.id,
                        &component.token,
                        &updated,
                    )
                    .await
                    {
                        warn!("Failed to update approval card {}: {}", req.id, e);
                    }

                    let payload_json = serde_json::to_string(&req).unwrap_or_else(|_| "{}".into());
                    let response_json =
                        serde_json::to_string(&decision).unwrap_or_else(|_| "{}".into());
                    let status = if approved { "approved" } else { "denied" };
                    let _ = self
                        .state
                        .db
                        .upsert_tool_approval_resolution(
                            &req.id,
                            req.channel_id,
                            Some(actor_id),
                            "approval",
                            &req.tool_name,
                            &payload_json,
                            status,
                            Some(&response_json),
                            req.created_at_ms,
                            Some(now_epoch_ms()),
                        )
                        .await;

                    let _ = self
                        .state
                        .dashboard_events
                        .send(DashboardEvent::ApprovalResolved {
                            id: req.id,
                            approved,
                            resolved_by: actor_id,
                            reason: None,
                        });
                }
                Err(e) => {
                    let msg = CreateInteractionResponseMessage::new()
                        .content(format!("❌ {}", e))
                        .ephemeral(true);
                    let _ = component
                        .create_response(&ctx.http, CreateInteractionResponse::Message(msg))
                        .await;
                }
            }
            return;
        }

        if let Some(id) = custom_id.strip_prefix("v2:open_modal:") {
            let Some(req) = self.state.bridge.get_modal(id).await else {
                let msg = CreateInteractionResponseMessage::new()
                    .content("❌ This form request has expired or was already submitted.")
                    .ephemeral(true);
                let _ = component
                    .create_response(&ctx.http, CreateInteractionResponse::Message(msg))
                    .await;
                return;
            };

            if !is_authorized_actor(req.authorized_user_id, actor_id, is_guild_moderator) {
                let msg = CreateInteractionResponseMessage::new()
                    .content("❌ You are not authorized to open this form.")
                    .ephemeral(true);
                let _ = component
                    .create_response(&ctx.http, CreateInteractionResponse::Message(msg))
                    .await;
                return;
            }

            let mut rows = Vec::new();
            for field in req.fields.iter().take(5) {
                let style = if field.paragraph {
                    InputTextStyle::Paragraph
                } else {
                    InputTextStyle::Short
                };
                let mut input = CreateInputText::new(style, &field.label, &field.custom_id)
                    .required(field.required);
                if let Some(ref ph) = field.placeholder {
                    input = input.placeholder(ph);
                }
                if let Some(ref def) = field.value {
                    input = input.value(def);
                }
                if let Some(min_len) = field.min_length {
                    input = input.min_length(min_len);
                }
                if let Some(max_len) = field.max_length {
                    input = input.max_length(max_len);
                }
                rows.push(CreateActionRow::InputText(input));
            }

            let modal = CreateModal::new(format!("v2:modal_submit:{}", req.id), &req.title)
                .components(rows);
            if let Err(e) = component
                .create_response(&ctx.http, CreateInteractionResponse::Modal(modal))
                .await
            {
                warn!("Failed to open modal {}: {}", req.id, e);
            }
        }
    }

    async fn handle_modal_interaction(&self, ctx: &Context, modal: &ModalInteraction) {
        let custom_id = modal.data.custom_id.as_str();
        let Some(id) = custom_id.strip_prefix("v2:modal_submit:") else {
            return;
        };

        let actor_id = modal.user.id.get();
        let is_guild_moderator = modal
            .member
            .as_ref()
            .and_then(|m| m.permissions)
            .is_some_and(|p| p.manage_guild() || p.administrator());

        let mut values = HashMap::new();
        for row in &modal.data.components {
            for comp in &row.components {
                if let ActionRowComponent::InputText(input) = comp {
                    values.insert(
                        input.custom_id.clone(),
                        input.value.clone().unwrap_or_default(),
                    );
                }
            }
        }

        match self
            .state
            .bridge
            .resolve_modal(id, actor_id, is_guild_moderator, values.clone())
            .await
        {
            Ok(req) => {
                let updated = components_v2::build_modal_trigger_card(&req, Some(actor_id), false);
                if components_v2::update_v2_interaction(&ctx.http, modal.id, &modal.token, &updated)
                    .await
                    .is_err()
                {
                    let msg = CreateInteractionResponseMessage::new()
                        .content("✅ Form submitted.")
                        .ephemeral(true);
                    let _ = modal
                        .create_response(&ctx.http, CreateInteractionResponse::Message(msg))
                        .await;
                }

                let payload_json = serde_json::to_string(&req).unwrap_or_else(|_| "{}".into());
                let response_json = serde_json::to_string(&values).unwrap_or_else(|_| "{}".into());
                let _ = self
                    .state
                    .db
                    .upsert_tool_approval_resolution(
                        &req.id,
                        req.channel_id,
                        Some(actor_id),
                        "modal",
                        &req.title,
                        &payload_json,
                        "submitted",
                        Some(&response_json),
                        req.created_at_ms,
                        Some(now_epoch_ms()),
                    )
                    .await;
            }
            Err(e) => {
                let msg = CreateInteractionResponseMessage::new()
                    .content(format!("❌ {}", e))
                    .ephemeral(true);
                let _ = modal
                    .create_response(&ctx.http, CreateInteractionResponse::Message(msg))
                    .await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn test_format_media_summary() {
        assert_eq!(format_media_summary(&[]), None);

        let one_img = vec![crate::media::MediaAttachment::Image {
            path: PathBuf::from("img.png"),
            name: "img.png".to_string(),
            ocr_text: None,
        }];
        assert_eq!(format_media_summary(&one_img), Some("1 image".to_string()));

        let two_imgs_one_audio = vec![
            crate::media::MediaAttachment::Image {
                path: PathBuf::from("img1.png"),
                name: "img1.png".to_string(),
                ocr_text: None,
            },
            crate::media::MediaAttachment::Image {
                path: PathBuf::from("img2.png"),
                name: "img2.png".to_string(),
                ocr_text: None,
            },
            crate::media::MediaAttachment::Audio {
                path: PathBuf::from("voice.wav"),
                name: "voice.wav".to_string(),
                transcript: "hello".to_string(),
            },
        ];
        assert_eq!(
            format_media_summary(&two_imgs_one_audio),
            Some("2 images, 1 voice note".to_string())
        );

        let files = vec![
            crate::media::MediaAttachment::File {
                path: PathBuf::from("doc.pdf"),
                name: "doc.pdf".to_string(),
                mime: "application/pdf".to_string(),
            },
            crate::media::MediaAttachment::File {
                path: PathBuf::from("data.csv"),
                name: "data.csv".to_string(),
                mime: "text/csv".to_string(),
            },
        ];
        assert_eq!(format_media_summary(&files), Some("2 files".to_string()));
    }
}
