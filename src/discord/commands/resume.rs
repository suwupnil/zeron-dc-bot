use crate::discord::topic;
use crate::error::BotResult;
use crate::state::AppState;
use serenity::all::{
    CommandInteraction, CommandOptionType, Context, CreateCommand, CreateCommandOption,
    EditInteractionResponse,
};

pub fn register() -> CreateCommand {
    CreateCommand::new("resume")
        .description("Resume monitoring a Sidnorez session in this channel")
        .add_option(
            CreateCommandOption::new(
                CommandOptionType::String,
                "session_id",
                "Optional Sidnorez session ID to resume or switch to",
            )
            .required(false),
        )
}

pub async fn run(ctx: &Context, command: &CommandInteraction, state: &AppState) -> BotResult<()> {
    // Immediately defer ephemeral response
    command.defer_ephemeral(&ctx.http).await?;

    let channel_id = command.channel_id.get();
    let specific_id = command
        .data
        .options
        .iter()
        .find(|opt| opt.name == "session_id")
        .and_then(|opt| opt.value.as_str());

    match state.resume_session(channel_id, specific_id).await {
        Ok(session) => {
            let _ = topic::update_channel_topic(ctx, channel_id, state).await;

            let edit = EditInteractionResponse::new().content(format!(
                "▶️ **Sidnorez Session Resumed**\n\
                 - **Session ID:** `{}`\n\
                 - **Kind:** `{}`\n\
                 - **Directory:** `{}`\n\
                 - **Active Model:** `{}`\n\
                 - **Effort:** `{}`\n\
                 Monitoring has resumed for this channel.",
                session.chat_id,
                session.kind,
                session.project_dir,
                session.model.as_deref().unwrap_or("default"),
                session.effort.as_deref().unwrap_or("default")
            ));
            command.edit_response(&ctx.http, edit).await?;
        }
        Err(e) => {
            let edit = EditInteractionResponse::new().content(format!(
                "⚠️ Could not resume session: {}\n\
                 Use `/spawn <directory>` or @mention the bot to create a new session.",
                e
            ));
            command.edit_response(&ctx.http, edit).await?;
        }
    }

    Ok(())
}
