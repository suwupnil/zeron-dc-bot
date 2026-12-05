use serenity::all::{
    CommandInteraction, CommandOptionType, Context, CreateCommand, CreateCommandOption,
    EditInteractionResponse,
};

use crate::error::BotResult;
use crate::state::AppState;

pub fn register_compact() -> CreateCommand {
    CreateCommand::new("compact")
        .description("Summarize older conversation history to free up context window tokens")
        .add_option(
            CreateCommandOption::new(
                CommandOptionType::String,
                "focus",
                "Optional topic or instructions to emphasize in the summary",
            )
            .required(false),
        )
}

pub fn register_context() -> CreateCommand {
    CreateCommand::new("context")
        .description("Inspect current model context window usage and token budget")
}

pub async fn run_compact(
    ctx: &Context,
    command: &CommandInteraction,
    state: &AppState,
) -> BotResult<()> {
    command.defer_ephemeral(&ctx.http).await?;
    let channel_id = command.channel_id.get();

    let Some(session) = state.get_session(channel_id).await else {
        command
            .edit_response(
                &ctx.http,
                EditInteractionResponse::new()
                    .content("❌ No active session in this channel. Use `/spawn` first."),
            )
            .await?;
        return Ok(());
    };

    let focus = command
        .data
        .options
        .iter()
        .find(|o| o.name == "focus")
        .and_then(|o| o.value.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let result = state.router.compact_session(&session, focus).await?;
    let msg = if result.messages_compacted == 0 {
        format!(
            "ℹ️ **Nothing to compact**\n• Estimated history tokens: ~{}\n• Status: {}",
            result.tokens_before, result.summary_preview
        )
    } else {
        format!(
            "🗜️ **Context Compacted**\n\
             • Messages summarized: **{}**\n\
             • Estimated tokens: **~{} → ~{}**\n\
             • Summary preview:\n> {}",
            result.messages_compacted,
            result.tokens_before,
            result.tokens_after,
            result.summary_preview.replace('\n', "\n> ")
        )
    };

    command
        .edit_response(&ctx.http, EditInteractionResponse::new().content(msg))
        .await?;
    Ok(())
}

pub async fn run_context(
    ctx: &Context,
    command: &CommandInteraction,
    state: &AppState,
) -> BotResult<()> {
    command.defer_ephemeral(&ctx.http).await?;
    let channel_id = command.channel_id.get();

    let Some(session) = state.get_session(channel_id).await else {
        command
            .edit_response(
                &ctx.http,
                EditInteractionResponse::new()
                    .content("❌ No active session in this channel. Use `/spawn` first."),
            )
            .await?;
        return Ok(());
    };

    let stats = state.router.inspect_context(&session).await?;
    let pct = if stats.context_window > 0 {
        (stats.total_tokens as f64 / stats.context_window as f64) * 100.0
    } else {
        0.0
    };

    let msg = format!(
        "📊 **Context Window Usage**\n\
         • **Model:** `{}`\n\
         • **Window:** ~{} tokens (auto-compact at ~{} tokens / 82%)\n\
         • **Used:** **~{} tokens ({:.1}%)**\n\
         • **Preamble + Skills:** ~{} tokens\n\
         • **Active History:** ~{} tokens ({} messages, summary present: `{}`)",
        stats.model_id,
        stats.context_window,
        stats.threshold_tokens,
        stats.total_tokens,
        pct,
        stats.preamble_tokens,
        stats.history_tokens,
        stats.history_messages,
        stats.has_summary
    );

    command
        .edit_response(&ctx.http, EditInteractionResponse::new().content(msg))
        .await?;
    Ok(())
}
