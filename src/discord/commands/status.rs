use crate::error::BotResult;
use crate::state::{AppState, SessionOrigin};
use serenity::all::{CommandInteraction, Context, CreateCommand, EditInteractionResponse};

pub fn register() -> CreateCommand {
    CreateCommand::new("status").description("Get info")
}

pub async fn run(ctx: &Context, command: &CommandInteraction, state: &AppState) -> BotResult<()> {
    // Immediately defer ephemeral response
    command.defer_ephemeral(&ctx.http).await?;

    let channel_id = command.channel_id.get();
    let session = state.get_session(channel_id).await;

    let content = match session {
        Some(s) => {
            let backend = state.router.backend_for_session(&s);
            let live_status = format!("native ({})", backend.backend_id());

            let parent_info = if let Some(ref parent_id) = s.parent_chat_id {
                format!("\n- **Parent Chat:** `{}` (Branch / Side Chat)", parent_id)
            } else {
                "\n- **Hierarchy:** Main Channel Chat".to_string()
            };

            let origin_desc = match s.origin {
                SessionOrigin::Spawn => "Project (/spawn) - side chats & thought process enabled",
                SessionOrigin::Tag => "Casual (@tag) - conversational & human-like",
            };

            let monitor_status = if s.is_closed {
                "🔴Unmonitored (use `/resume` or `/spawn` to enable)"
            } else {
                "🟢 Active"
            };

            let decision_model_desc = if state.decision.is_configured() {
                format!("Cloudflare Workers AI (`{}`)", state.decision.model)
            } else {
                "Fallback heuristic (Cloudflare unconfigured)".to_string()
            };

            let crabs_section = match state.db.list_crab_runs_for_channel(channel_id, 3).await {
                Ok(runs) if !runs.is_empty() => {
                    let lines: Vec<String> = runs
                        .into_iter()
                        .map(|r| {
                            let short: String = r.task.chars().take(60).collect();
                            format!(
                                "  - `{}` [{}]: {}",
                                &r.id[..8.min(r.id.len())],
                                r.status,
                                short.replace('\n', " ")
                            )
                        })
                        .collect();
                    format!("\n- **Recent Crab Runs:**\n{}", lines.join("\n"))
                }
                _ => String::new(),
            };

            format!(
                "📊 **Sidnorez Session Status**\n\
                 - **Chat ID:** `{}`\n\
                 - **Origin:** {}\n\
                 - **Monitoring:** {}\n\
                 - **Kind:** `{}`{}\n\
                 - **Live Status:** `{}`\n\
                 - **Active Model:** `{}`\n\
                 - **Effort:** `{}`\n\
                 - **Project Directory:** `{}`\n\
                 - **Decision Model:** {}{}",
                s.chat_id,
                origin_desc,
                monitor_status,
                s.kind,
                parent_info,
                live_status,
                s.model.as_deref().unwrap_or("default"),
                s.effort.as_deref().unwrap_or("default"),
                if s.project_dir.is_empty() { "No directory" } else { &s.project_dir },
                decision_model_desc,
                crabs_section,
            )
        }
        None => {
            "ℹ️ No Sidnorez session linked to this channel yet.\n\
             Use `/spawn <directory>` to start a project session, or @mention the bot to start a casual conversation.".to_string()
        }
    };

    let edit = EditInteractionResponse::new().content(content);
    command.edit_response(&ctx.http, edit).await?;

    Ok(())
}
